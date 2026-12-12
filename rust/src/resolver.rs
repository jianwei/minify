use crate::{Config, Kind, NO_MIN_PATTERN};
use axum::body::Bytes;
use axum::http::Uri;
use regex::Regex;
use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug)]
pub struct Source {
    pub path: PathBuf,
    pub logical: String,
    pub skip: bool,
    pub mtime: u64,
    pub compiled: Option<Bytes>,
    pub(crate) stamp: crate::cache::Stamp,
}

#[derive(Clone, Debug)]
pub struct Selection {
    pub sources: Vec<Source>,
    pub kind: Kind,
    pub missing: bool,
    pub mtime: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResolveError {
    Redirect,
    Empty,
    BadRequest,
    Compat,
}

/// 提取 PHP 入口查询参数。旧路径形式的参数覆盖请求查询串。
pub fn query(uri: &Uri) -> Option<String> {
    match uri.path() {
        "/min" | "/min/" | "/min/index.php" => Some(uri.query().unwrap_or_default().to_owned()),
        path => path.strip_prefix("/min/").and_then(|tail| {
            ["b=", "f=", "g="]
                .iter()
                .any(|name| tail.starts_with(name))
                .then(|| tail.to_owned())
        }),
    }
}

#[derive(Default)]
struct Params {
    files: Option<String>,
    base: Option<String>,
    groups: Option<String>,
}

impl Params {
    fn parse(query: &str) -> Self {
        let mut params = Self::default();
        for (key, value) in form_urlencoded::parse(query.as_bytes()).take(1000) {
            let key = key.trim_start_matches(' ');
            let (name, array) = match key.split_once('[') {
                Some((name, tail)) if tail.contains(']') => (name, true),
                _ => (key, false),
            };
            let slot = match name {
                "f" => &mut params.files,
                "b" => &mut params.base,
                "g" => &mut params.groups,
                _ => continue,
            };
            *slot = Some(if array {
                "Array".to_owned()
            } else {
                value.replace('\0', "")
            });
        }
        params
    }

    fn files(&self) -> Result<Option<(&str, Vec<&str>)>, ResolveError> {
        let Some(files) = self.files.as_deref() else {
            return Ok(None);
        };
        if files.contains("//") || files.contains('\\') {
            return Err(ResolveError::BadRequest);
        }
        let files = unique_list(files)?;
        let extension = files[0]
            .rsplit_once('.')
            .map(|(_, extension)| extension)
            .filter(|extension| matches!(*extension, "css" | "less" | "sass" | "scss" | "js"))
            .ok_or(ResolveError::BadRequest)?;
        if files.iter().any(|file| {
            !matches!(file.rsplit_once('.'), Some((stem, ext)) if !stem.is_empty() && ext == extension)
        }) {
            return Err(ResolveError::BadRequest);
        }
        let base = self.base.as_deref().unwrap_or_default();
        if self.base.is_some()
            && (base.contains("..") || base == "." || base.split('/').any(str::is_empty))
        {
            return Err(ResolveError::BadRequest);
        }
        Ok(Some((base, files)))
    }
}

fn unique_list(value: &str) -> Result<Vec<&str>, ResolveError> {
    let mut seen = HashSet::new();
    let values: Vec<_> = value.split(',').collect();
    if values.iter().all(|item| seen.insert(item)) {
        Ok(values)
    } else {
        Err(ResolveError::BadRequest)
    }
}

pub(crate) struct Roots {
    document: PathBuf,
    allowed: Vec<PathBuf>,
    aliases: Vec<(String, PathBuf)>,
}

impl Roots {
    pub(crate) fn new(cfg: &Config) -> Result<Self, ResolveError> {
        let document = fs::canonicalize(&cfg.doc_root).map_err(|_| ResolveError::BadRequest)?;
        let aliases: Vec<_> = cfg
            .symlinks
            .iter()
            .filter_map(|(key, target)| {
                let alias = key.strip_prefix("//")?.trim_end_matches('/');
                let prefix = if alias.is_empty() {
                    "/".to_owned()
                } else {
                    format!("/{alias}/")
                };
                Some((prefix, target.clone()))
            })
            .collect();
        let default_root = cfg.allow_dirs.is_empty()
            || (cfg.allow_dirs.len() == 1 && cfg.allow_dirs[0].as_os_str() == "//");
        let allowed = if default_root && aliases.is_empty() {
            vec![document.clone()]
        } else {
            cfg.allow_dirs
                .iter()
                .map(|path| {
                    let value = path.to_string_lossy();
                    match value.strip_prefix("//") {
                        Some(relative) => document.join(relative.trim_start_matches('/')),
                        None => path.clone(),
                    }
                })
                .chain(aliases.iter().map(|(_, target)| target.clone()))
                .filter_map(|path| fs::canonicalize(path).ok())
                .collect()
        };
        Ok(Self {
            document,
            allowed,
            aliases,
        })
    }

    pub(crate) fn allows(&self, path: &Path) -> bool {
        self.allowed
            .iter()
            .any(|directory| path.starts_with(directory))
    }

    fn web_file(&self, logical: &str) -> PathBuf {
        for (alias, target) in &self.aliases {
            if let Some(relative) = logical.strip_prefix(alias) {
                return target.join(relative.trim_start_matches('/'));
            }
        }
        self.document.join(logical.trim_start_matches('/'))
    }

    fn group_file(&self, file: &str) -> (PathBuf, String) {
        if let Some(relative) = file.strip_prefix("//") {
            let relative = relative.trim_start_matches('/');
            return (self.document.join(relative), format!("/{relative}"));
        }
        let path = PathBuf::from(file);
        let logical = match path.strip_prefix(&self.document) {
            Ok(relative) => format!("/{}", relative.display()),
            Err(_) => file.to_owned(),
        };
        (path, logical)
    }

    fn checked_source(
        &self,
        path: PathBuf,
        logical: String,
        pattern: Option<&Regex>,
        offset: i64,
    ) -> Option<(Source, Kind)> {
        if hidden_basename(&path) {
            return None;
        }
        let path = fs::canonicalize(path).ok()?;
        if hidden_basename(&path) || !self.allows(&path) {
            return None;
        }
        let kind = match path.extension()?.to_str()? {
            "js" => Kind::Js,
            "css" | "less" | "sass" | "scss" => Kind::Css,
            _ => return None,
        };
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || File::open(&path).is_err() {
            return None;
        }
        let mtime = meta
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs())
            .saturating_add_signed(offset.saturating_mul(3600));
        let basename = path.file_name()?.to_str()?;
        let skip = pattern.is_some_and(|pattern| pattern.is_match(basename));
        Some((
            Source {
                path,
                logical,
                skip,
                mtime,
                compiled: None,
                stamp: meta.into(),
            },
            kind,
        ))
    }
}

fn hidden_basename(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

fn select(cfg: &Config, params: Params, static_request: bool) -> Result<Selection, ResolveError> {
    let roots = Roots::new(cfg)?;
    let mut candidates = Vec::new();
    if let Some(groups) = &params.groups {
        for group in unique_list(groups)? {
            let files = cfg.groups.get(group).ok_or(ResolveError::BadRequest)?;
            candidates.extend(files.iter().map(|file| roots.group_file(file)));
        }
    }
    if !cfg.groups_only {
        if let Some((base, files)) = params.files()? {
            for file in files {
                let logical = if base.is_empty() {
                    format!("/{file}")
                } else {
                    format!("/{base}/{file}")
                };
                candidates.push((roots.web_file(&logical), logical));
            }
        }
    }

    static DEFAULT_PATTERN: OnceLock<Regex> = OnceLock::new();
    let custom_pattern;
    let pattern = match cfg.no_min_pattern.as_deref() {
        None => None,
        Some(NO_MIN_PATTERN) => Some(
            DEFAULT_PATTERN.get_or_init(|| Regex::new(NO_MIN_PATTERN).expect("默认正则表达式有效")),
        ),
        Some(raw) => {
            custom_pattern = Regex::new(raw).map_err(|_| ResolveError::BadRequest)?;
            Some(&custom_pattern)
        }
    };
    let mut sources = Vec::with_capacity(candidates.len());
    let mut missing = false;
    let mut kind = None;
    let mut compat = false;
    let mut mtime = 0;
    for (path, logical) in candidates {
        let Some((source, current)) =
            roots.checked_source(path, logical, pattern, cfg.uploader_hours_behind)
        else {
            if missing {
                return Err(ResolveError::BadRequest);
            }
            missing = true;
            continue;
        };
        if kind.is_some_and(|previous| previous != current) {
            if !static_request {
                return Err(ResolveError::BadRequest);
            }
            compat = true;
        }
        kind.get_or_insert(current);
        mtime = mtime.max(source.mtime);
        sources.push(source);
    }
    let kind = kind.ok_or(ResolveError::BadRequest)?;
    if compat && (!static_request || !missing) {
        return Err(ResolveError::Compat);
    }
    Ok(Selection {
        sources,
        kind,
        missing,
        mtime,
    })
}

pub fn resolve(cfg: &Config, query: &str) -> Result<Selection, ResolveError> {
    let params = Params::parse(query);
    match (params.files.as_deref(), params.groups.as_deref()) {
        (None, None) => Err(ResolveError::Redirect),
        (Some("" | "0"), None) => Err(ResolveError::Empty),
        _ => select(cfg, params, false),
    }
}

pub(crate) fn resolve_static(cfg: &Config, query: &str) -> Result<Selection, ResolveError> {
    select(cfg, Params::parse(query), true)
}
