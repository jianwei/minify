use axum::{
    body::Bytes,
    http::{header, HeaderMap, HeaderValue, StatusCode},
};
use minify_service::{protocol, Config, Kind};

const MTIME: u64 = 1_711_111_111;

fn resource(
    cfg: &Config,
    headers: &HeaderMap,
    query: &str,
    debug: bool,
) -> axum::response::Response {
    protocol::respond(
        cfg,
        headers,
        query,
        Kind::Js,
        MTIME,
        debug,
        Bytes::from_static(b"var x=1;"),
    )
}

#[test]
fn resources_keep_php_browser_cache_settings() {
    let cfg = Config::default();
    for (query, cache_control) in [
        ("f=a.js", "max-age=1800"),
        ("f=a.js&123abc", "max-age=31536000"),
        ("f=a.js&v=", "max-age=31536000"),
        ("f=a.js&%76%5B%5D=next", "max-age=31536000"),
        ("f=a.js%26123", "max-age=1800"),
    ] {
        let response = resource(&cfg, &HeaderMap::new(), query, false);
        assert_eq!(response.status(), StatusCode::OK, "{query}");
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            cache_control,
            "{query}"
        );
        assert!(response.headers().contains_key(header::EXPIRES), "{query}");
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/x-javascript; charset=utf-8"
        );
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "8");
        assert_eq!(response.headers()[header::VARY], "Accept-Encoding");
    }
}

#[test]
fn gzip_keeps_legacy_encoding_aliases_and_browser_rules() {
    let cfg = Config::default();
    let mut headers = HeaderMap::new();
    for (value, expected) in [
        ("gzip;q=0, deflate", false),
        ("deflate", false),
        ("gzip, br", true),
        ("compress, x-gzip;q=0.5", true),
    ] {
        headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static(value));
        assert_eq!(protocol::gzip(&cfg, &headers), expected, "{value}");
    }
    let response = resource(&cfg, &headers, "f=a.js", false);
    assert_eq!(response.headers()[header::CONTENT_ENCODING], "x-gzip");
    assert_eq!(response.headers()[header::ETAG], "\"pub1711111111;gz\"");

    headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static("Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)"),
    );
    let response = resource(&cfg, &headers, "f=a.js", false);
    assert!(!response.headers().contains_key(header::CONTENT_ENCODING));
    assert!(!response.headers().contains_key(header::VARY));

    headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static("Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1; SV1)"),
    );
    assert!(protocol::gzip(&cfg, &headers));
}

#[test]
fn conditional_get_preserves_time_and_cross_encoding_etag() {
    let cfg = Config::default();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::IF_NONE_MATCH,
        HeaderValue::from_static("\"other\", \"pub1711111111;gz\""),
    );
    let response = protocol::conditional(&cfg, &headers, "f=a.js", MTIME, false).unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(response.headers()[header::ETAG], "\"pub1711111111;gz\"");
    assert!(!response.headers().contains_key(header::CONTENT_LENGTH));
    assert!(!response.headers().contains_key(header::CONTENT_ENCODING));
    assert!(!response.headers().contains_key(header::VARY));

    headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"other\""));
    assert!(protocol::conditional(&cfg, &headers, "f=a.js", MTIME, false).is_none());
    headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    let date =
        httpdate::fmt_http_date(std::time::UNIX_EPOCH + std::time::Duration::from_secs(MTIME));
    headers.insert(
        header::IF_MODIFIED_SINCE,
        HeaderValue::from_str(&format!("{date}; length=123")).unwrap(),
    );
    let response = protocol::conditional(&cfg, &headers, "f=a.js", MTIME, false).unwrap();
    assert_eq!(response.headers()[header::ETAG], "\"pub1711111111\"");
    assert_eq!(response.headers()[header::VARY], "Accept-Encoding");
    assert!(protocol::conditional(&cfg, &headers, "f=a.js", MTIME, true).is_none());
}

#[test]
fn debug_requires_enable_switch_and_turns_off_browser_cache() {
    let mut cfg = Config::default();
    let mut headers = HeaderMap::new();
    let uri = "/min/?f=ASSETS/a.js";
    headers.insert(
        header::COOKIE,
        HeaderValue::from_static("other=1; minifyDebug=missing%20f%3Dassets%2F%3F.js"),
    );
    assert!(!protocol::debug(&cfg, &headers, uri, "f=ASSETS/a.js&debug"));
    cfg.allow_debug = true;
    assert!(protocol::debug(&cfg, &headers, uri, "f=ASSETS/a.js"));
    assert!(protocol::debug(
        &cfg,
        &HeaderMap::new(),
        uri,
        "f=ASSETS/a.js&debug"
    ));
    assert!(!protocol::debug(
        &cfg,
        &headers,
        "/min/?f=ASSETS/ab.js",
        "f=ASSETS/ab.js"
    ));
    let response = resource(&cfg, &headers, "f=ASSETS/a.js&1", true);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "max-age=0");
    assert!(!response.headers().contains_key(header::EXPIRES));
}

#[test]
fn disabled_output_encoding_and_private_cache_headers() {
    let cfg = Config {
        encode_output: false,
        is_public: false,
        invalidate: true,
        charset: String::new(),
        ..Config::default()
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::IF_NONE_MATCH,
        HeaderValue::from_static("\"pri1711111111\""),
    );
    headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    let response = resource(&cfg, &headers, "f=a.js", false);
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::ETAG], "\"pri1711111111\"");
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "max-age=1800, private"
    );
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/x-javascript"
    );
    assert!(!response.headers().contains_key(header::CONTENT_ENCODING));
    assert!(!response.headers().contains_key(header::VARY));
}
