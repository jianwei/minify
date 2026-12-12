use crate::{protocol, resolver, styles::StyleError, Config, Kind};
use axum::body::Body;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::Response;
use flate2::{write::GzEncoder, Compression};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const STATIC_URL: &str = "/min/static/";
const STATIC_CACHE_CONTROL: &str = "max-age=31536000";
const DISABLED: &str =
    "Minify static serving is not enabled. Set $min_enableStatic = true; in config.php";
const NO_DIRECTORY: &str = "Directory is not writable.";
const NOT_FOUND: &str = "File not found";

struct StaticRequest<'a> {
    generation: &'a str,
    query: &'a str,
}

impl<'a> StaticRequest<'a> {
    fn parse(uri: &'a Uri) -> Result<Self, StatusCode> {
        let tail = uri
            .path_and_query()
            .and_then(|value| value.as_str().strip_prefix(STATIC_URL))
            .ok_or(StatusCode::NOT_FOUND)?;
        let (generation, query) = tail.split_once('/').ok_or(StatusCode::NOT_FOUND)?;
        if !is_generation(generation) {
            return Err(StatusCode::NOT_FOUND);
        }
        let mut seen = HashSet::new();
        for pair in query.split('&') {
            let (name, value) = pair.split_once('=').ok_or(StatusCode::BAD_REQUEST)?;
            if !matches!(name, "b" | "f" | "g" | "z")
                || !seen.insert(name)
                || (name == "z" && !matches!(value, ".css" | ".js"))
            {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
        Ok(Self { generation, query })
    }

    fn requested_kind(&self) -> Option<Kind> {
        if self.query.ends_with(".js") {
            Some(Kind::Js)
        } else if self.query.ends_with(".css") {
            Some(Kind::Css)
        } else {
            None
        }
    }

    fn canonical_location(&self, generation: &str, kind: Kind) -> Option<String> {
        let extension = match kind {
            Kind::Js => ".js",
            Kind::Css => ".css",
        };
        if !self.query.ends_with(extension) {
            Some(format!(
                "{STATIC_URL}{generation}/{}&z={extension}",
                self.query
            ))
        } else if generation != self.generation {
            Some(format!("{STATIC_URL}{generation}/{}", self.query))
        } else {
            None
        }
    }

    fn cache_name(&self) -> String {
        blake3::hash(self.query.as_bytes()).to_hex().to_string()
    }
}

fn is_generation(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn generation_dir(root: &Path, generation: &str) -> Option<PathBuf> {
    let directory = root.join(generation);
    fs::symlink_metadata(&directory)
        .ok()?
        .is_dir()
        .then_some(directory)
}

fn current_generation(root: &Path) -> io::Result<Option<String>> {
    let mut first: Option<String> = None;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if is_generation(&name)
            && entry.file_type()?.is_dir()
            && first.as_ref().is_none_or(|old| &name < old)
        {
            first = Some(name);
        }
    }
    Ok(first)
}

fn ensure_generation(root: &Path) -> io::Result<String> {
    if let Some(current) = current_generation(root)? {
        return Ok(current);
    }
    let name = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string();
    match fs::create_dir(root.join(&name)) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    current_generation(root)?.ok_or_else(|| io::Error::other("无法建立静态缓存目录"))
}

fn file_within(directory: &Path, relative: &Path) -> Option<PathBuf> {
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    let base = fs::canonicalize(directory).ok()?;
    let path = fs::canonicalize(base.join(relative)).ok()?;
    if !path.starts_with(&base) || !path.is_file() {
        return None;
    }
    Some(path)
}

fn load(root: &Path, request: &StaticRequest<'_>) -> Option<(Kind, PathBuf)> {
    let kind = request.requested_kind()?;
    let directory = generation_dir(root, request.generation)?;
    let name = Path::new(".rust").join(request.cache_name());
    file_within(&directory, &name)
        .or_else(|| file_within(&directory, Path::new(request.query)))
        .map(|path| (kind, path))
}

fn persist(root: &Path, generation: &str, name: &str, content: &[u8]) -> io::Result<()> {
    let base =
        generation_dir(root, generation).ok_or_else(|| io::Error::other("静态目录不存在"))?;
    let directory = base.join(".rust");
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    if !fs::symlink_metadata(&directory)?.is_dir() {
        return Err(io::Error::other("静态缓存目录无效"));
    }
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    file.write_all(content)?;
    file.persist(directory.join(name))?;
    Ok(())
}

fn plain(status: StatusCode, body: &'static str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Body::from(body))
        .expect("静态错误响应有效")
}

fn content(kind: Kind, bytes: Vec<u8>) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, mime(kind))
        .header(header::CACHE_CONTROL, STATIC_CACHE_CONTROL)
        .body(Body::from(bytes))
        .expect("静态资源响应有效")
}

fn mime(kind: Kind) -> &'static str {
    match kind {
        Kind::Js => "application/x-javascript;charset=utf-8",
        Kind::Css => "text/css;charset=utf-8",
    }
}

fn fresh(headers: &HeaderMap, etag: &str, modified_secs: u64) -> bool {
    if headers.contains_key(header::IF_NONE_MATCH) {
        return headers
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|value| {
                let value = value.trim();
                value == "*" || value.strip_prefix("W/").unwrap_or(value) == etag
            });
    }
    headers
        .get(header::IF_MODIFIED_SINCE)
        .and_then(|value| httpdate::parse_http_date(value.to_str().ok()?).ok())
        .and_then(|date| date.duration_since(UNIX_EPOCH).ok())
        .is_some_and(|date| date.as_secs() >= modified_secs)
}

fn gzip(bytes: &[u8], level: u32) -> io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(level));
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn cached(cfg: &Config, headers: &HeaderMap, kind: Kind, path: &Path) -> io::Result<Response> {
    let meta = fs::metadata(path)?;
    let modified = meta.modified()?;
    let since_epoch = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
    let encoded = protocol::gzip(cfg, headers);
    let suffix = if encoded { "-gzip" } else { "" };
    let etag = format!("\"{:x}-{:x}{suffix}\"", meta.len(), since_epoch.as_micros());
    let mut builder = Response::builder()
        .header(header::CACHE_CONTROL, STATIC_CACHE_CONTROL)
        .header(
            header::LAST_MODIFIED,
            httpdate::fmt_http_date(modified.max(UNIX_EPOCH)),
        )
        .header(header::ETAG, &etag);
    if cfg.encode_output {
        builder = builder.header(header::VARY, "Accept-Encoding");
    }
    if fresh(headers, &etag, since_epoch.as_secs()) {
        return Ok(builder
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
            .expect("静态条件响应有效"));
    }
    let bytes = fs::read(path)?;
    let bytes = if encoded {
        builder = builder.header(header::CONTENT_ENCODING, "gzip");
        gzip(&bytes, cfg.encode_level)?
    } else {
        bytes
    };
    Ok(builder
        .header(header::CONTENT_TYPE, mime(kind))
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(Body::from(bytes))
        .expect("静态资源响应有效"))
}

pub fn serve(
    cfg: &Config,
    uri: &Uri,
    headers: &HeaderMap,
    generate: impl FnOnce(&resolver::Selection) -> Result<Vec<u8>, StyleError>,
) -> Option<Response> {
    if uri.path() == "/min/static" {
        let location = match uri.query().filter(|query| !query.is_empty()) {
            Some(query) => format!("{STATIC_URL}?{query}"),
            None => STATIC_URL.to_owned(),
        };
        return Some(
            Response::builder()
                .status(StatusCode::MOVED_PERMANENTLY)
                .header(header::LOCATION, location)
                .body(Body::empty())
                .unwrap_or_else(|_| plain(StatusCode::BAD_REQUEST, "Bad URL")),
        );
    }
    let parsed = StaticRequest::parse(uri);
    if let Ok(request) = &parsed {
        if let Some((kind, path)) = load(&cfg.static_dir, request) {
            return Some(cached(cfg, headers, kind, &path).unwrap_or_else(|_| {
                plain(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
            }));
        }
    }
    // 与旧服务器的 !-f 一致。兼容模式也要命中已发布的同一份静态内容。
    if cfg.compat_only {
        return None;
    }
    if !cfg.enable_static {
        return Some(plain(StatusCode::OK, DISABLED));
    }
    let request = match parsed {
        Ok(request) => request,
        Err(StatusCode::NOT_FOUND) => return Some(plain(StatusCode::NOT_FOUND, NOT_FOUND)),
        Err(_) => return Some(plain(StatusCode::BAD_REQUEST, "Bad URL")),
    };
    let generation = match ensure_generation(&cfg.static_dir) {
        Ok(generation) => generation,
        Err(_) => return Some(plain(StatusCode::INTERNAL_SERVER_ERROR, NO_DIRECTORY)),
    };
    let selection = match resolver::resolve_static(cfg, request.query) {
        Ok(selection) => selection,
        Err(resolver::ResolveError::Compat) => return None,
        Err(_) => return Some(plain(StatusCode::NOT_FOUND, NOT_FOUND)),
    };
    if selection.missing {
        return Some(plain(StatusCode::BAD_REQUEST, "Bad URL: missing file"));
    }
    if let Some(location) = request.canonical_location(&generation, selection.kind) {
        return Some(
            Response::builder()
                .status(StatusCode::MOVED_PERMANENTLY)
                .header(header::CACHE_CONTROL, STATIC_CACHE_CONTROL)
                .header(header::LOCATION, location)
                .body(Body::empty())
                .unwrap_or_else(|_| plain(StatusCode::BAD_REQUEST, "Bad URL")),
        );
    }
    let bytes = match generate(&selection) {
        Ok(bytes) => bytes,
        Err(StyleError::Denied) => return Some(plain(StatusCode::BAD_REQUEST, "Bad URL")),
        Err(StyleError::Unsupported) => return None,
    };
    if persist(&cfg.static_dir, &generation, &request.cache_name(), &bytes).is_err() {
        return Some(plain(StatusCode::INTERNAL_SERVER_ERROR, NO_DIRECTORY));
    }
    Some(content(selection.kind, bytes))
}
