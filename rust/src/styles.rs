use crate::cache::{stamp, Stamp};
use crate::resolver::{Roots, Selection};
use crate::{Config, Kind};
use axum::body::Bytes;
use moka::sync::Cache;
use oxc_css_parser::ast::{AtRule, Statement};
use oxc_css_parser::{Allocator, ParserBuilder, Syntax};
use regex::Regex;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

const MAX_IMPORT_DEPTH: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StyleError {
    Denied,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FileStamp {
    path: PathBuf,
    stamp: Stamp,
    mtime: u64,
}

type Dependencies = HashMap<PathBuf, Option<FileStamp>>;

struct Compiled {
    css: Bytes,
    dependencies: Dependencies,
    mtime: u64,
}

impl Compiled {
    fn fresh(&self, roots: &Roots) -> bool {
        self.dependencies
            .iter()
            .all(|(path, expected)| probe(path, roots).as_ref() == Ok(expected))
    }

    fn weight(&self) -> u32 {
        let mut size = self.css.len().saturating_add(128);
        for (logical, snapshot) in &self.dependencies {
            size = size
                .saturating_add(logical.as_os_str().len())
                .saturating_add(
                    snapshot
                        .as_ref()
                        .map_or(0, |item| item.path.as_os_str().len()),
                )
                .saturating_add(128);
        }
        u32::try_from(size).unwrap_or(u32::MAX)
    }
}

pub struct Styles {
    compiled: Cache<PathBuf, Arc<Compiled>>,
}

impl Styles {
    pub fn new(max_bytes: u64) -> Self {
        Self {
            compiled: Cache::builder()
                .weigher(|_: &PathBuf, result: &Arc<Compiled>| result.weight())
                .max_capacity(max_bytes)
                .build(),
        }
    }

    pub fn required(selection: &Selection) -> bool {
        selection.kind == Kind::Css
            && selection
                .sources
                .iter()
                .any(|source| preprocessor(&source.path))
    }

    pub fn compile(&self, cfg: &Config, selection: &mut Selection) -> Result<(), StyleError> {
        if !Self::required(selection) {
            return Ok(());
        }
        let roots = Roots::new(cfg).map_err(|_| StyleError::Denied)?;
        for source in &mut selection.sources {
            if !preprocessor(&source.path) {
                continue;
            }
            let cached = self.compiled.get(&source.path);
            let result = match cached {
                Some(result) if result.fresh(&roots) => result,
                _ => {
                    self.compiled.invalidate(&source.path);
                    let result = self
                        .compiled
                        .try_get_with(source.path.clone(), || {
                            compile_stylesheet(&roots, &source.path, cfg.compat_origin.is_some())
                        })
                        .map_err(|error| *error)?;
                    if !result.fresh(&roots) {
                        return Err(StyleError::Denied);
                    }
                    result
                }
            };
            source.mtime = source.mtime.max(result.mtime);
            selection.mtime = selection.mtime.max(source.mtime);
            source.compiled = Some(result.css.clone());
        }
        Ok(())
    }
}

fn extension(path: &Path) -> Option<&str> {
    path.extension().and_then(|value| value.to_str())
}

fn preprocessor(path: &Path) -> bool {
    matches!(extension(path), Some("less" | "sass" | "scss"))
}

fn probe(path: &Path, roots: &Roots) -> Result<Option<FileStamp>, StyleError> {
    let resolved = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return if roots.allows(path) {
                Ok(None)
            } else {
                Err(StyleError::Denied)
            };
        }
        Err(_) => return Err(StyleError::Denied),
    };
    if !roots.allows(&resolved)
        || resolved
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
    {
        return Err(StyleError::Denied);
    }
    let meta = fs::metadata(&resolved).map_err(|_| StyleError::Denied)?;
    if meta.is_dir() {
        return Ok(None);
    }
    if !meta.is_file() {
        return Err(StyleError::Denied);
    }
    let stamp = stamp(&resolved).map_err(|_| StyleError::Denied)?;
    let mtime = meta
        .modified()
        .map_err(|_| StyleError::Denied)?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    Ok(Some(FileStamp {
        path: resolved,
        stamp,
        mtime,
    }))
}

struct Staging<'a> {
    roots: &'a Roots,
    mirror: &'a Path,
    less: bool,
    legacy: bool,
    visited: HashSet<PathBuf>,
    dependencies: Dependencies,
}

impl Staging<'_> {
    fn inspect(&mut self, path: &Path) -> Result<Option<FileStamp>, StyleError> {
        if let Some(recorded) = self.dependencies.get(path) {
            return Ok(recorded.clone());
        }
        let found = probe(path, self.roots)?;
        self.dependencies.insert(path.to_path_buf(), found.clone());
        Ok(found)
    }

    fn resolve_import(&mut self, base: &Path, href: &str) -> Result<Vec<PathBuf>, StyleError> {
        let relative = Path::new(href);
        if relative.is_absolute() || relative.as_os_str().is_empty() {
            return Err(StyleError::Denied);
        }
        let exact = normalize_absolute(&base.join(relative))?;
        if self.less {
            if self.inspect(&exact)?.is_some() {
                return Ok(vec![exact]);
            }
            if extension(&exact).is_none() {
                let completed = exact.with_extension("less");
                if self.inspect(&completed)?.is_some() {
                    return Ok(vec![completed]);
                }
            }
            return Ok(Vec::new());
        }
        let suffixes = ["sass", "scss", "css"];
        let candidates = if extension(&exact).is_some_and(|ext| suffixes.contains(&ext)) {
            vec![exact.clone()]
        } else {
            suffixes
                .iter()
                .map(|suffix| append_suffix(&exact, suffix))
                .collect()
        };
        let mut found = Vec::new();
        for path in candidates {
            if self.inspect(&path)?.is_some() {
                found.push(path.clone());
            }
            if let Some(partial) = partial(&path) {
                if self.inspect(&partial)?.is_some() {
                    found.push(partial);
                }
            }
        }
        if !found.is_empty() {
            return Ok(found);
        }
        for suffix in suffixes {
            for name in ["_index", "index"] {
                let path = exact.join(format!("{name}.{suffix}"));
                if self.inspect(&path)?.is_some() {
                    found.push(path);
                }
            }
        }
        Ok(found)
    }

    fn stage(&mut self, path: &Path, depth: usize) -> Result<(), StyleError> {
        if depth > MAX_IMPORT_DEPTH
            || !matches!(extension(path), Some("css" | "less" | "sass" | "scss"))
        {
            return Err(StyleError::Denied);
        }
        if !self.visited.insert(path.to_path_buf()) {
            return Ok(());
        }
        let found = self.inspect(path)?.ok_or(StyleError::Denied)?;
        let original = fs::read_to_string(&found.path).map_err(|_| StyleError::Denied)?;
        let text = original.strip_prefix('\u{feff}').unwrap_or(&original);
        if probe(path, self.roots)?.as_ref() != Some(&found) {
            return Err(StyleError::Denied);
        }
        let shadow = shadow_path(self.mirror, path)?;
        let parent = shadow.parent().ok_or(StyleError::Denied)?;
        fs::create_dir_all(parent).map_err(|_| StyleError::Denied)?;
        fs::write(shadow, text).map_err(|_| StyleError::Denied)?;

        let directory = path.parent().ok_or(StyleError::Denied)?;
        let scan = imports(text, self.less, extension(path) == Some("sass"))?;
        self.legacy |= scan.legacy;
        for asset in scan.assets {
            let asset = asset.split('#').next().unwrap_or_default();
            if asset.is_empty() || asset.contains(':') {
                return Err(StyleError::Denied);
            }
            self.inspect(&normalize_absolute(&directory.join(asset))?)?;
        }
        for href in scan.imports {
            for imported in self.resolve_import(directory, &href)? {
                self.stage(&imported, depth + 1)?;
            }
        }
        Ok(())
    }
}

fn normalize_absolute(path: &Path) -> Result<PathBuf, StyleError> {
    let mut result = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => result.push(name),
            Component::ParentDir if result.pop() => {}
            _ => return Err(StyleError::Denied),
        }
    }
    Ok(result)
}

fn shadow_path(mirror: &Path, path: &Path) -> Result<PathBuf, StyleError> {
    Ok(mirror.join(path.strip_prefix("/").map_err(|_| StyleError::Denied)?))
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

fn partial(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    (!name.starts_with('_')).then(|| path.with_file_name(format!("_{name}")))
}

fn compile_stylesheet(
    roots: &Roots,
    source: &Path,
    php_available: bool,
) -> Result<Arc<Compiled>, StyleError> {
    let mirror = tempfile::tempdir().map_err(|_| StyleError::Denied)?;
    let mirror_path = fs::canonicalize(mirror.path()).map_err(|_| StyleError::Denied)?;
    let mut staging = Staging {
        roots,
        mirror: &mirror_path,
        less: extension(source) == Some("less"),
        legacy: false,
        visited: HashSet::new(),
        dependencies: HashMap::new(),
    };
    staging.stage(source, 0)?;
    if staging.legacy {
        return Err(if php_available {
            StyleError::Unsupported
        } else {
            StyleError::Denied
        });
    }
    let input = shadow_path(&mirror_path, source)?;
    let stylesheet = fs::read_to_string(&input).map_err(|_| StyleError::Unsupported)?;
    let mut options = undercoat::Options::default();
    options.less.disable_plugin_rule = true;
    let output = undercoat::compile_file(&input, &stylesheet, &options)
        .map_err(|_| StyleError::Unsupported)?;
    for dependency in &output.deps {
        let shadow = fs::canonicalize(dependency).map_err(|_| StyleError::Denied)?;
        let logical = shadow
            .strip_prefix(&mirror_path)
            .map_err(|_| StyleError::Denied)?;
        if !staging.visited.contains(&Path::new("/").join(logical)) {
            return Err(StyleError::Denied);
        }
    }
    let mtime = staging
        .dependencies
        .values()
        .flatten()
        .map(|file| file.mtime)
        .max()
        .unwrap_or(0);
    Ok(Arc::new(Compiled {
        css: Bytes::from(output.css),
        dependencies: staging.dependencies,
        mtime,
    }))
}

#[derive(Default)]
struct ImportScan {
    imports: Vec<String>,
    assets: Vec<String>,
    legacy: bool,
}

fn imports(text: &str, less: bool, indented: bool) -> Result<ImportScan, StyleError> {
    let mut scan = ImportScan::default();
    // 这些 LESS 函数自行读文件，编译器的依赖清单不会记录其读取结果。
    static FILE_OPERATIONS: OnceLock<Regex> = OnceLock::new();
    if less {
        let normalized = unescape_css(text);
        let file_operations = FILE_OPERATIONS.get_or_init(|| {
            Regex::new(r"(?i)(@plugin)\b|\b(?:data-uri|image-size|image-width|image-height)\s*\(")
                .expect("文件操作正则表达式有效")
        });
        for operation in file_operations.captures_iter(&normalized) {
            if operation.get(1).is_some() {
                return Err(StyleError::Denied);
            }
            scan.legacy = true;
            let end = operation.get(0).expect("文件操作匹配项存在").end();
            if let Some(arguments) = function_arguments(&normalized[end..]) {
                if let Some((path, suffix)) = import_items(arguments)
                    .last()
                    .and_then(|last| quoted(last.trim()))
                {
                    if suffix.trim().is_empty() && !path.contains("@{") {
                        scan.assets.push(path.to_owned());
                    }
                }
            }
        }
    }
    let text = if indented {
        Cow::Owned(undercoat::scss::indented::to_scss(text))
    } else {
        Cow::Borrowed(text)
    };
    // lesserphp 允许直接将 LESS 变量作为导入语句。移除此语句后仍检查其余静态依赖。
    let text = if less {
        static VARIABLE_IMPORT: OnceLock<Regex> = OnceLock::new();
        let pattern = VARIABLE_IMPORT.get_or_init(|| {
            Regex::new(r"(?i)@import\s+(?:\([a-z,\s]+\)\s*)?@[a-z_][a-z_0-9-]*\s*;")
                .expect("LESS 变量导入正则表达式有效")
        });
        if pattern.is_match(&text) {
            scan.legacy = true;
            Cow::Owned(pattern.replace_all(&text, " ").into_owned())
        } else {
            text
        }
    } else {
        text
    };
    let allocator = Allocator::default();
    let mut parser = ParserBuilder::new(&allocator, &text)
        .syntax(if less { Syntax::Less } else { Syntax::Scss })
        .build();
    let ast = parser
        .parse::<oxc_css_parser::ast::Stylesheet>()
        .map_err(|_| {
            let normalized = unescape_css(&text).to_ascii_lowercase();
            if scan.legacy
                || ["@import", "@use", "@forward"]
                    .iter()
                    .any(|name| normalized.contains(name))
            {
                StyleError::Denied
            } else {
                StyleError::Unsupported
            }
        })?;
    collect(&ast.statements, &text, less, &mut scan)?;
    Ok(scan)
}

fn collect(
    statements: &[Statement<'_>],
    text: &str,
    less: bool,
    scan: &mut ImportScan,
) -> Result<(), StyleError> {
    for statement in statements {
        let block = match statement {
            Statement::AtRule(at) => {
                at_import(at, text, less, scan)?;
                at.block.as_ref()
            }
            Statement::QualifiedRule(rule) => Some(&rule.block),
            Statement::UnknownQualifiedRule(rule) => Some(&rule.block),
            Statement::LessMixinDefinition(rule) => Some(&rule.block),
            Statement::LessConditionalQualifiedRule(rule) => Some(&rule.block),
            Statement::KeyframeBlock(rule) => Some(&rule.block),
            Statement::UnknownSassAtRule(rule) => rule.block.as_ref(),
            Statement::SassIfAtRule(rule) => {
                for branch in std::iter::once(&rule.if_clause).chain(rule.else_if_clauses.iter()) {
                    collect(&branch.block.statements, text, less, scan)?;
                }
                rule.else_clause.as_ref()
            }
            _ => None,
        };
        if let Some(block) = block {
            collect(&block.statements, text, less, scan)?;
        }
    }
    Ok(())
}

fn at_import(
    at: &AtRule<'_>,
    text: &str,
    less: bool,
    scan: &mut ImportScan,
) -> Result<(), StyleError> {
    let name = at.name.name.to_ascii_lowercase();
    if !matches!(name.as_str(), "import" | "use" | "forward") {
        return Ok(());
    }
    let span = at.prelude.as_ref().ok_or(StyleError::Denied)?.span();
    let raw = text.get(span.start..span.end).ok_or(StyleError::Denied)?;
    static COMMENT: OnceLock<Regex> = OnceLock::new();
    let raw = COMMENT
        .get_or_init(|| Regex::new(r"(?s)/\*.*?\*/").expect("注释正则表达式有效"))
        .replace_all(raw, "");
    let raw = raw.trim();
    if raw.contains('\\') || raw.contains("#{") {
        return Err(StyleError::Denied);
    }
    if less {
        if name != "import" {
            return Ok(());
        }
        if raw.contains('@') {
            scan.legacy = true;
            if let Ok(Some(path)) = less_import(raw) {
                if !path.contains('@') {
                    scan.imports.push(path.to_owned());
                } else if Path::new(path).is_absolute() {
                    return Err(StyleError::Denied);
                }
            }
        } else if let Some(path) = less_import(raw)? {
            scan.imports.push(path.to_owned());
        }
    } else if name == "import" {
        for item in import_items(raw) {
            if let Some((path, suffix)) = quoted(item.trim()) {
                if suffix.trim().is_empty() && !css_import_path(path) {
                    scan.imports.push(path.to_owned());
                }
            }
        }
    } else {
        let (path, _) = quoted(raw).ok_or(StyleError::Denied)?;
        if !path.starts_with("sass:") {
            scan.imports.push(path.to_owned());
        }
    }
    Ok(())
}

fn import_items(raw: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut start = 0;
    let mut quote = None;
    let mut depth = 0_usize;
    for (index, ch) in raw.char_indices() {
        if let Some(end) = quote {
            if end == ch {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(&raw[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    items.push(&raw[start..]);
    items
}

fn function_arguments(raw: &str) -> Option<&str> {
    let mut quote = None;
    let mut depth = 0_usize;
    for (index, ch) in raw.char_indices() {
        if let Some(end) = quote {
            if end == ch {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' if depth == 0 => return Some(&raw[..index]),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn less_import(raw: &str) -> Result<Option<&str>, StyleError> {
    let (flags, raw) = if let Some(flags) = raw.strip_prefix('(') {
        let (flags, raw) = flags.split_once(')').ok_or(StyleError::Denied)?;
        let flags: Vec<_> = flags.split(',').map(str::trim).collect();
        if flags.iter().any(|option| {
            ![
                "reference",
                "inline",
                "less",
                "css",
                "once",
                "multiple",
                "optional",
            ]
            .contains(option)
        }) {
            return Err(StyleError::Denied);
        }
        (flags, raw.trim_start())
    } else {
        (Vec::new(), raw)
    };
    let path = if let Some((_, inner)) = raw.split_once("url(") {
        let (inside, _) = inner.split_once(')').ok_or(StyleError::Denied)?;
        inside.trim().trim_matches(['"', '\''])
    } else {
        quoted(raw)
            .map(|(path, _)| path)
            .ok_or(StyleError::Denied)?
    };
    let force = flags.contains(&"inline") || flags.contains(&"less");
    if !force && (remote(path) || path.ends_with(".wxss") || less_css_path(path)) {
        return Ok(None);
    }
    Ok(Some(path))
}

fn quoted(raw: &str) -> Option<(&str, &str)> {
    let quote = raw.chars().next().filter(|ch| matches!(ch, '"' | '\''))?;
    raw[1..].split_once(quote)
}

fn remote(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    value.starts_with("https://") || value.starts_with("http://") || value.starts_with("//")
}

fn css_import_path(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    remote(value)
        || [".css", ".wxss", ".less"]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
}

fn less_css_path(value: &str) -> bool {
    value
        .as_bytes()
        .windows(4)
        .enumerate()
        .any(|(index, segment)| {
            matches!(segment[0], b'#' | b'.' | b'&' | b'?')
                && &segment[1..] == b"css"
                && matches!(value.as_bytes().get(index + 4), None | Some(b'?' | b';'))
        })
}

fn unescape_css(text: &str) -> Cow<'_, str> {
    if !text.contains('\\') {
        return Cow::Borrowed(text);
    }
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        let mut value = 0;
        let mut digits = 0;
        while let Some(digit) = chars.peek().and_then(|ch| ch.to_digit(16)) {
            if digits == 6 {
                break;
            }
            chars.next();
            value = value * 16 + digit;
            digits += 1;
        }
        if digits != 0 {
            if chars.peek().is_some_and(|ch| ch.is_ascii_whitespace()) {
                chars.next();
            }
            output.push(char::from_u32(value).unwrap_or('\u{fffd}'));
        } else if let Some(next) = chars.next() {
            if !matches!(next, '\r' | '\n') {
                output.push(next);
            }
        }
    }
    Cow::Owned(output)
}
