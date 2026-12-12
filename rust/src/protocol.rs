use crate::{Config, Kind};
use axum::{
    body::{Body, Bytes},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::Response,
};
use regex::{bytes::RegexBuilder, Regex};
use std::{
    sync::OnceLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const LONG_MAX_AGE: u64 = 31_536_000;
const LAST_HTTP_DATE_SECOND: u64 = 253_402_300_799;
const LEGACY_IE: &str = "Mozilla/4.0 (compatible; MSIE ";
const DEBUG_URL: &str = "https://github.com/mrclay/minify/blob/master/docs/Debugging.wiki.md";
const MISSING_SPEC_URL: &str =
    "https://github.com/mrclay/minify/blob/master/docs/CommonProblems.wiki.md#long-url-parameters-are-ignored";

fn has_query_key(query: &str, name: &str) -> bool {
    form_urlencoded::parse(query.as_bytes()).any(|(key, _)| {
        let key = key.trim_start_matches(' ').split('\0').next().unwrap_or("");
        key == name
            || key
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('[') && rest.contains(']'))
    })
}

fn buggy_ie(headers: &HeaderMap) -> bool {
    let Some(ua) = headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some(version) = ua.strip_prefix(LEGACY_IE) else {
        return false;
    };
    if ua.contains("Opera") {
        return false;
    }
    let version = version
        .split(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
        .next()
        .and_then(|part| part.parse::<f64>().ok())
        .unwrap_or(0.0);
    version < 6.0 || (version == 6.0 && !ua.contains("SV1"))
}

fn gzip_encoding(cfg: &Config, headers: &HeaderMap) -> Option<HeaderValue> {
    static GZIP_TOKEN: OnceLock<Regex> = OnceLock::new();
    if !cfg.encode_output || buggy_ie(headers) {
        return None;
    }
    let matcher = GZIP_TOKEN.get_or_init(|| {
        Regex::new(r"(?:^|,)\s*((?:x-)?gzip)\s*(?:$|,|;\s*q=(?:0\.|1))").expect("gzip 匹配式有效")
    });
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        if value.starts_with("gzip,") || value.starts_with("deflate, gzip,") {
            return Some(HeaderValue::from_static("gzip"));
        }
        if let Some(fields) = matcher.captures(value) {
            let name = if &fields[1] == "x-gzip" {
                "x-gzip"
            } else {
                "gzip"
            };
            return Some(HeaderValue::from_static(name));
        }
    }
    None
}

pub fn gzip(cfg: &Config, headers: &HeaderMap) -> bool {
    gzip_encoding(cfg, headers).is_some()
}

fn debug_cookie_matches(cookie: &str, uri: &str) -> bool {
    let value = percent_encoding::percent_decode_str(cookie).decode_utf8_lossy();
    value.split_ascii_whitespace().any(|pattern| {
        let mut source = String::new();
        let mut cursor = 0;
        for (index, mark) in pattern.match_indices(['*', '?']) {
            source.push_str(&regex::escape(&pattern[cursor..index]));
            source.push_str(if mark == "*" { ".*" } else { "." });
            cursor = index + mark.len();
        }
        source.push_str(&regex::escape(&pattern[cursor..]));
        RegexBuilder::new(&source)
            .case_insensitive(true)
            .unicode(false)
            .build()
            .is_ok_and(|regex| regex.is_match(uri.as_bytes()))
    })
}

pub fn debug(cfg: &Config, headers: &HeaderMap, uri: &str, query: &str) -> bool {
    if !cfg.allow_debug {
        return false;
    }
    if has_query_key(query, "debug") {
        return true;
    }
    let cookie = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == "minifyDebug").then_some(value)
        });
    cookie.is_some_and(|value| value != "0" && debug_cookie_matches(value, uri))
}

fn date(seconds: u64) -> String {
    httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(seconds.min(LAST_HTTP_DATE_SECOND)))
}

fn header_value(value: &str) -> HeaderValue {
    HeaderValue::from_str(value).unwrap_or_else(|_| HeaderValue::from_static(""))
}

fn etag(cfg: &Config, mtime: u64, gzip: bool) -> String {
    let scope = if cfg.is_public { "pub" } else { "pri" };
    let suffix = if gzip { ";gz" } else { "" };
    format!("\"{scope}{mtime}{suffix}\"")
}

fn cache_headers(cfg: &Config, query: &str, mtime: u64, debug: bool, tag: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let max_age = if debug {
        0
    } else if has_query_key(query, "v")
        || query
            .as_bytes()
            .windows(2)
            .any(|pair| pair[0] == b'&' && pair[1].is_ascii_digit())
    {
        LONG_MAX_AGE
    } else {
        cfg.max_age
    };
    if max_age > 0 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        headers.insert(
            header::EXPIRES,
            header_value(&date(now.saturating_add(max_age))),
        );
    }
    let privacy = if cfg.is_public { "" } else { ", private" };
    headers.insert(
        header::CACHE_CONTROL,
        header_value(&format!("max-age={max_age}{privacy}")),
    );
    headers.insert(header::LAST_MODIFIED, header_value(&date(mtime)));
    headers.insert(header::ETAG, header_value(tag));
    headers
}

fn matches_normalized_tag(candidate: &str, base: &str) -> bool {
    candidate == base
        || candidate
            .strip_prefix(base.strip_suffix('"').unwrap_or(base))
            .is_some_and(|suffix| {
                let bytes = suffix.as_bytes();
                bytes.len() == 4
                    && bytes[0] == b';'
                    && bytes[1..3]
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    && bytes[3] == b'"'
            })
}

pub fn conditional(
    cfg: &Config,
    headers: &HeaderMap,
    query: &str,
    mtime: u64,
    debug: bool,
) -> Option<Response> {
    if debug
        || cfg.invalidate
        || (!headers.contains_key(header::IF_NONE_MATCH)
            && !headers.contains_key(header::IF_MODIFIED_SINCE))
    {
        return None;
    }
    let base_tag = etag(cfg, mtime, false);
    let matched_tag = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .find(|candidate| matches_normalized_tag(candidate, &base_tag));
    // 4.0.2 以 ETag 或日期任一条件满足为准。日期附加字段来自旧版浏览器。
    let tag = if let Some(matched) = matched_tag {
        matched
    } else {
        let raw_date = headers.get(header::IF_MODIFIED_SINCE)?.to_str().ok()?;
        let date = raw_date.split(';').next()?.trim();
        let since = httpdate::parse_http_date(date).ok()?;
        if since.duration_since(UNIX_EPOCH).ok()?.as_secs() < mtime {
            return None;
        }
        &base_tag
    };
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NOT_MODIFIED;
    *response.headers_mut() = cache_headers(cfg, query, mtime, false, tag);
    if gzip(cfg, headers) {
        response
            .headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    Some(response)
}

pub fn respond(
    cfg: &Config,
    headers: &HeaderMap,
    query: &str,
    kind: Kind,
    mtime: u64,
    debug: bool,
    body: Bytes,
) -> Response {
    if let Some(response) = conditional(cfg, headers, query, mtime, debug) {
        return response;
    }
    let encoding = gzip_encoding(cfg, headers);
    let tag = etag(cfg, mtime, encoding.is_some());
    let mut fields = cache_headers(cfg, query, mtime, debug, &tag);
    let mime = match kind {
        Kind::Js => "application/x-javascript",
        Kind::Css => "text/css",
    };
    let content_type = if cfg.charset.is_empty() {
        HeaderValue::from_static(mime)
    } else {
        HeaderValue::from_str(&format!("{mime}; charset={}", cfg.charset))
            .unwrap_or_else(|_| HeaderValue::from_static(mime))
    };
    fields.insert(header::CONTENT_TYPE, content_type);
    fields.insert(
        header::CONTENT_LENGTH,
        header_value(&body.len().to_string()),
    );
    if cfg.encode_output && !buggy_ie(headers) {
        fields.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if let Some(encoding) = encoding {
        fields.insert(header::CONTENT_ENCODING, encoding);
    }
    let mut response = Response::new(Body::from(body));
    *response.headers_mut() = fields;
    response
}

fn simple_response(
    status: StatusCode,
    body: String,
    header: HeaderName,
    value: HeaderValue,
) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(header, value);
    response
}

fn html_error(status: StatusCode, extra: &str, url: &str) -> Response {
    let title = format!(
        "{} {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or("")
    );
    let mut body = format!("<h1>{title}</h1>{extra}");
    if !url.is_empty() {
        body.push_str(&format!("<p>Please see <a href='{url}'>{url}</a>.</p>"));
    }
    simple_response(
        status,
        body,
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    )
}

pub fn error(status: StatusCode) -> Response {
    let url = if matches!(
        status,
        StatusCode::BAD_REQUEST | StatusCode::INTERNAL_SERVER_ERROR
    ) {
        DEBUG_URL
    } else {
        ""
    };
    html_error(status, "", url)
}

pub fn no_sources_specified() -> Response {
    html_error(
        StatusCode::BAD_REQUEST,
        r#"<p>No "f" or "g" parameters were detected.</p>"#,
        MISSING_SPEC_URL,
    )
}

pub fn redirect(location: &str) -> Response {
    simple_response(
        StatusCode::FOUND,
        String::new(),
        header::LOCATION,
        header_value(location),
    )
}
