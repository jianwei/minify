use std::{borrow::Cow, path::Path, sync::LazyLock};

use lightningcss::stylesheet::{ParserOptions, PrinterOptions, StyleSheet};
use oxc_allocator::Allocator;
use oxc_ast::ast::TemplateLiteral;
use oxc_ast_visit::Visit;
use oxc_codegen::{Codegen, CodegenOptions, LegalComment};
use oxc_parser::Parser;
use oxc_span::SourceType;
use regex::Regex;

use crate::{Config, Kind};

const JS_SEPARATOR: &str = "\n;";
const MISSING_SOURCE: &str = "/* Minify: at least one missing file. See https://github.com/mrclay/minify/blob/master/docs/Debugging.wiki.md */\n";
const IMPORT_WARNING: &str = "/* See https://github.com/mrclay/minify/blob/master/docs/CommonProblems.wiki.md#imports-can-appear-in-invalid-locations-in-combined-css-files */\n";

static CHARSET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@charset[^;]+;\s*").expect("固定的 CSS 字符集模式"));
static IMPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@import.*?;").expect("固定的 CSS 导入模式"));
static COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/").expect("固定的 CSS 注释模式"));
static REFERENCES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
         /\* [\s\S]*? \*/
         | @import \s+ (?:"(?P<import_double>(?:[^"\\]|\\.)*)"|'(?P<import_single>(?:[^'\\]|\\.)*)')
         | \b url\( \s* (?:"(?P<url_double>(?:[^"\\]|\\.)*)"|'(?P<url_single>(?:[^'\\]|\\.)*)'|(?P<url_bare>(?:[^)"'\s\\]|\\.)+)) \s* \)
         | "(?:[^"\\]|\\.)*" | '(?:[^'\\]|\\.)*'
        "#,
    )
    .expect("固定的 CSS 地址模式")
});
static REFERENCE_START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i-u:url\(|@import)").expect("固定的 CSS 地址探针"));
static CONDITIONAL_COMMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/[/*]@(?:cc_on|if|elif|else|end)\b").expect("固定的 JS 条件注释模式")
});

pub struct Input<'a> {
    pub path: &'a Path,
    pub content: &'a [u8],
    pub skip: bool,
}

/// 保留原服务的拼接顺序与处理边界。
pub fn combine(
    cfg: &Config,
    kind: Kind,
    inputs: &[Input<'_>],
    missing: bool,
    debug: bool,
) -> Result<Vec<u8>, String> {
    let debug = debug && !cfg.concat_only;
    let sources = inputs.iter().map(|input| {
        let content = input
            .content
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(input.content);
        let text = std::str::from_utf8(content).map_err(|_| "源文件不是 UTF-8".to_owned())?;
        Ok((Some(input.path), text, cfg.concat_only || input.skip))
    });
    let missing_source = missing.then_some(Ok((None, MISSING_SOURCE, true)));
    let sources = missing_source.into_iter().chain(sources);
    let output = match kind {
        Kind::Js => combine_js(sources, debug)?,
        Kind::Css => combine_css(cfg, sources, debug)?,
    };
    Ok(output.into_bytes())
}

type Source<'a> = Result<(Option<&'a Path>, &'a str, bool), String>;

fn combine_js<'a>(
    sources: impl Iterator<Item = Source<'a>>,
    debug: bool,
) -> Result<String, String> {
    let mut parts = Vec::new();
    let mut pending = Vec::new();
    let mut current_mode = None;
    for source in sources {
        let (path, text, skip) = source?;
        if debug {
            parts.push(number_lines(text, source_name(path)));
            continue;
        }
        if let Some(mode) = current_mode {
            if skip != mode || path.is_none() {
                parts.push(process_js_group(&pending, mode)?);
                pending.clear();
            }
        }
        if path.is_none() {
            parts.push(process_js_group(&[text], true)?);
            current_mode = None;
            continue;
        }
        pending.push(text);
        current_mode = Some(skip);
    }
    if let Some(mode) = current_mode {
        parts.push(process_js_group(&pending, mode)?);
    }
    Ok(parts.join(JS_SEPARATOR))
}

fn process_js_group(parts: &[&str], skip: bool) -> Result<String, String> {
    let text = match parts {
        [single] => Cow::Borrowed(*single),
        _ => Cow::Owned(parts.join(JS_SEPARATOR)),
    };
    if skip {
        return Ok(trim_php(&text.replace("\r\n", "\n")).to_owned());
    }
    if text.contains('@') && CONDITIONAL_COMMENT.is_match(&text) {
        return Err("脚本含有旧版条件注释".into());
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &text, SourceType::cjs()).parse();
    if !parsed.errors.is_empty() {
        return Err("无法安全压缩 JavaScript".into());
    }
    let mut options = CodegenOptions::minify();
    options.comments.legal = LegalComment::Inline;
    let code = Codegen::new()
        .with_options(options)
        .build(&parsed.program)
        .code;
    if !code.contains('`') {
        return Ok(code);
    }
    if text.contains('`') {
        let mut templates = Templates::default();
        templates.visit_program(&parsed.program);
        if !templates.0.is_empty() {
            return Ok(code);
        }
    }
    legacy_strings(&code)
}

#[derive(Default)]
struct Templates<'a>(Vec<&'a TemplateLiteral<'a>>);

impl<'a> Visit<'a> for Templates<'a> {
    fn visit_template_literal(&mut self, literal: &TemplateLiteral<'a>) {
        self.0.push(self.alloc(literal));
    }
}

/// Oxc 可能将旧脚本中的普通字符串打印为 ES2015 模板。按语法节点恢复引号，
/// 避免替换正则、注释或字符串正文中的反引号。含原生模板的脚本不走这里。
fn legacy_strings(code: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, code, SourceType::cjs()).parse();
    if !parsed.errors.is_empty() {
        return Err("无法检查压缩后脚本".into());
    }
    let mut templates = Templates::default();
    templates.visit_program(&parsed.program);
    templates
        .0
        .sort_unstable_by_key(|template| template.span.start);
    let mut output = String::with_capacity(code.len());
    let mut offset = 0;
    for literal in templates.0 {
        let [part] = literal.quasis.as_slice() else {
            return Err("压缩后出现插值模板".into());
        };
        let value = part.value.cooked.ok_or("无法安全还原旧版脚本的字符串")?;
        let mut quoted = serde_json::to_string(value.as_str()).map_err(|_| "字符串转义失败")?;
        if part.lone_surrogates {
            // Oxc 用 U+FFFD 后跟四位十六进制标记孤立代理项和 U+FFFD 自身。
            quoted = quoted.replace('\u{fffd}', "\\u");
        }
        output.push_str(&code[offset..literal.span.start as usize]);
        output.push_str(
            &quoted
                .replace('\u{2028}', "\\u2028")
                .replace('\u{2029}', "\\u2029"),
        );
        offset = literal.span.end as usize;
    }
    output.push_str(&code[offset..]);
    Ok(output)
}

fn combine_css<'a>(
    cfg: &Config,
    sources: impl Iterator<Item = Source<'a>>,
    debug: bool,
) -> Result<String, String> {
    let mut output = String::new();
    for source in sources {
        let (path, text, skip) = source?;
        let mut css = if debug {
            Cow::Owned(number_lines(text, source_name(path)))
        } else if path.is_none() && !cfg.concat_only {
            Cow::Borrowed(trim_php(text))
        } else if text.contains("@charset") {
            CHARSET.replace_all(text, "")
        } else {
            Cow::Borrowed(text)
        };
        if let Some(path) = path.filter(|_| cfg.rewrite_css_uris) {
            // 在打印器重新选择引号或转义前改写，避免把转义后的字符串当作路径。
            css = rewrite_urls(css, path, cfg)?;
        }
        if !skip && !debug {
            output.push_str(&print_css(&css)?);
        } else {
            output.push_str(&css);
        }
    }
    Ok(handle_imports(output, cfg.bubble_css_imports))
}

fn print_css(css: &str) -> Result<String, String> {
    // 原服务只压缩单个文件。保留规则与回退声明的次序。
    let stylesheet = StyleSheet::parse(css, ParserOptions::default())
        .map_err(|_| "无法安全解析 CSS".to_owned())?;
    stylesheet
        .to_css(PrinterOptions {
            minify: true,
            ..PrinterOptions::default()
        })
        .map(|result| result.code)
        .map_err(|_| "无法安全压缩 CSS".to_owned())
}

pub(crate) fn public_directory(path: &Path, cfg: &Config) -> Result<String, String> {
    let dir = path.parent().ok_or("缺少 CSS 源目录")?;
    let mut path = None;
    for (link, target) in &cfg.symlinks {
        if let Some(link) = link.strip_prefix("//") {
            if let Ok(suffix) = dir.strip_prefix(target) {
                path = Some(Path::new(link).join(suffix));
                break;
            }
        }
    }
    let dir = path
        .as_deref()
        .or_else(|| dir.strip_prefix(&cfg.doc_root).ok());
    let dir = dir
        .and_then(Path::to_str)
        .ok_or("无法确定 CSS 的公开目录")?;
    if dir.is_empty() {
        return Ok("/".into());
    }
    Ok(format!("/{dir}/"))
}

fn rewrite_urls<'a>(css: Cow<'a, str>, path: &Path, cfg: &Config) -> Result<Cow<'a, str>, String> {
    if !REFERENCE_START.is_match(&css) {
        return Ok(css);
    }
    let mut directory = None;
    let mut rewritten = None;
    let mut from = 0;
    for captures in REFERENCES.captures_iter(&css) {
        let reference = [
            "import_double",
            "import_single",
            "url_double",
            "url_single",
            "url_bare",
        ]
        .into_iter()
        .find_map(|key| captures.name(key).map(|matched| (key, matched)));
        let Some((key, uri)) = reference else {
            continue;
        };
        let start = captures.get(0).expect("正则表达式的完整匹配").start();
        if key.starts_with("url_") && css[..start].ends_with(['-', '\\']) {
            continue;
        }
        let raw_value = uri.as_str();
        if raw_value.is_empty() || raw_value.starts_with(['/', '#']) || has_scheme(raw_value) {
            continue;
        }
        if raw_value.contains('\\') {
            return Err("CSS 使用带转义的相对地址".into());
        }
        let dir = match &directory {
            Some(dir) => dir,
            None => directory.insert(public_directory(path, cfg)?),
        };
        let value = root_relative(dir, raw_value);
        let out = rewritten
            .get_or_insert_with(|| String::with_capacity(css.len().saturating_add(dir.len())));
        out.push_str(&css[from..uri.start()]);
        let quote = if key == "url_bare"
            && value.contains(|ch: char| ch.is_ascii_whitespace() || "()'\"".contains(ch))
        {
            out.push('"');
            Some('"')
        } else if key.ends_with("_double") {
            Some('"')
        } else if key.ends_with("_single") {
            Some('\'')
        } else {
            None
        };
        if let Some(quote) = quote {
            push_escaped(out, &value, quote);
            if key == "url_bare" {
                out.push(quote);
            }
        } else {
            out.push_str(&value);
        }
        from = uri.end();
    }
    if let Some(mut output) = rewritten {
        output.push_str(&css[from..]);
        Ok(Cow::Owned(output))
    } else {
        Ok(css)
    }
}

fn has_scheme(value: &str) -> bool {
    let mut bytes = value.bytes();
    if !bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic()) {
        return false;
    }
    bytes.find(|byte| !byte.is_ascii_alphanumeric() && !b"+.-".contains(byte)) == Some(b':')
}

fn push_escaped(out: &mut String, value: &str, quote: char) {
    let mut from = 0;
    for (offset, _) in value.match_indices(['\\', quote]) {
        out.push_str(&value[from..offset]);
        out.push('\\');
        from = offset;
    }
    out.push_str(&value[from..]);
}

fn root_relative(dir: &str, reference: &str) -> String {
    let query = reference.find(['?', '#']).unwrap_or(reference.len());
    let (path, suffix) = reference.split_at(query);
    let mut joined = String::with_capacity(dir.len().saturating_add(reference.len()));
    joined.push_str(dir);
    joined.push_str(path);
    if !joined.contains("./") {
        joined.push_str(suffix);
        return joined;
    }
    let mut components = Vec::new();
    let mut parts = joined.split('/').peekable();
    while let Some(part) = parts.next() {
        match part {
            "." if parts.peek().is_some() => {}
            ".." if parts.peek().is_some() && components.len() > 1 => {
                components.pop();
            }
            _ => components.push(part),
        }
    }
    let mut result = components.join("/");
    result.push_str(suffix);
    result
}

fn handle_imports(css: String, bubble: bool) -> String {
    if !css.contains("@import") {
        return css;
    }
    if bubble {
        let mut imports = String::new();
        for matched in IMPORT.find_iter(&css) {
            imports.push_str(matched.as_str());
        }
        imports.push_str(&IMPORT.replace_all(&css, ""));
        return imports;
    }
    let css_without_comments = COMMENT.replace_all(&css, "");
    match (
        css_without_comments.find('{'),
        css_without_comments.rfind("@import"),
    ) {
        (Some(rule), Some(import)) if rule < import => format!("{IMPORT_WARNING}{css}"),
        _ => css,
    }
}

fn trim_php(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n', '\r', '\u{b}', '\0'])
}

fn source_name(path: Option<&Path>) -> &str {
    path.and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or("id::missingFile")
}

fn number_lines(text: &str, name: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let width = text.split('\n').count().to_string().len();
    let mut output = String::new();
    let mut inside_comment = false;
    for (index, line) in text.split('\n').enumerate() {
        let close = if inside_comment { "*|" } else { "*/" };
        if index % 50 == 0 {
            let safe_name = name.replace(['\r', '\n'], " ").replace("*/", "* /");
            output.push_str(&format!("\n/* {safe_name} {close}\n\n"));
        }
        let number = index + 1;
        let line = line.trim_end_matches([' ', '\t', '\r', '\u{b}', '\0']);
        if line.is_empty() {
            output.push_str(&format!("/* {number:<width$} {close}\n"));
        } else {
            output.push_str(&format!("/* {number:<width$} {close} {line}\n"));
        }
        inside_comment = comment_at_line_end(line, inside_comment);
    }
    output
}

fn comment_at_line_end(line: &str, mut inside_comment: bool) -> bool {
    let mut quote = None;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        let next = chars.peek().copied();
        if inside_comment {
            if ch == '*' && next == Some('/') {
                inside_comment = false;
                chars.next();
            }
        } else if let Some(delimiter) = quote {
            if ch == '\\' {
                chars.next();
            } else if ch == delimiter {
                quote = None;
            }
        } else if ch == '/' && next == Some('*') {
            inside_comment = true;
            chars.next();
        } else if ch == '/' && next == Some('/') {
            break;
        } else if matches!(ch, '"' | '\'' | '\x60') {
            quote = Some(ch);
        }
    }
    inside_comment
}
