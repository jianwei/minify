use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use flate2::read::GzDecoder;
use minify_service::resolver::{self, ResolveError};
use minify_service::styles::{StyleError, Styles};
use minify_service::{static_service, Config, Kind};
use std::fs;
use std::io::Read;
use tempfile::TempDir;

fn assets() -> (TempDir, Config) {
    let root = tempfile::tempdir().unwrap();
    let doc = root.path().join("web");
    let static_dir = root.path().join("static");
    fs::create_dir_all(doc.join("js")).unwrap();
    fs::create_dir_all(doc.join("css")).unwrap();
    fs::create_dir(&static_dir).unwrap();
    for file in ["js/a.js", "js/b.js", "js/c.min.js", "js/你好 + %.js"] {
        fs::write(doc.join(file), "window.app ||= {};").unwrap();
    }
    fs::write(doc.join("css/basic.css"), "body { color: green; }").unwrap();
    fs::write(
        doc.join("css/source.less"),
        "@color: green; body { color: @color; }",
    )
    .unwrap();
    (
        root,
        Config {
            doc_root: doc,
            static_dir,
            ..Config::default()
        },
    )
}

#[test]
fn retains_unmodified_queries_and_legacy_path_form() {
    for (url, raw) in [
        ("/min/?f=js/a.js&20261212", "f=js/a.js&20261212"),
        ("/min/index.php?g=shell", "g=shell"),
        (
            "/min/b=js&f=a.js%2Cb.js&987?f=d.css",
            "b=js&f=a.js%2Cb.js&987",
        ),
    ] {
        assert_eq!(resolver::query(&url.parse().unwrap()).as_deref(), Some(raw));
    }
    assert_eq!(resolver::query(&"/min/builder/".parse().unwrap()), None);
}

#[test]
fn group_order_is_preserved_before_explicit_files() {
    let (_fixture, mut cfg) = assets();
    cfg.groups
        .insert("shell".into(), vec!["//js/b.js".into(), "//js/a.js".into()]);
    let result = resolver::resolve(&cfg, "g=shell&b=js&f=c.min.js").unwrap();
    assert_eq!(result.kind, Kind::Js);
    let files: Vec<_> = result
        .sources
        .iter()
        .map(|item| item.logical.as_str())
        .collect();
    assert_eq!(files, ["/js/b.js", "/js/a.js", "/js/c.min.js"]);
    assert!(result.sources[2].skip);
    assert!(!result.sources[0].skip);
}

#[test]
fn missing_file_warning_is_returned_only_with_a_remaining_source() {
    let (_fixture, cfg) = assets();
    let found = resolver::resolve(&cfg, "b=js&f=missing.js,a.js").unwrap();
    assert!(found.missing);
    assert_eq!(found.sources.len(), 1);
    assert!(matches!(
        resolver::resolve(&cfg, "b=js&f=missing.js,missing2.js,a.js"),
        Err(ResolveError::BadRequest)
    ));
}

#[test]
fn rejects_duplicate_sources_and_multiple_content_types() {
    let (_fixture, mut cfg) = assets();
    cfg.groups.insert("shell".into(), vec!["//js/a.js".into()]);
    for raw in [
        "g=shell,shell",
        "g=unknown",
        "b=js&f=a.js,a.js",
        "f=js/a.js,css/basic.css",
        "g=shell&f=css/basic.css",
    ] {
        assert!(
            matches!(resolver::resolve(&cfg, raw), Err(ResolveError::BadRequest)),
            "{raw}"
        );
    }
}

#[test]
fn distinguishes_bare_empty_and_preprocessor_requests() {
    let (_fixture, cfg) = assets();
    assert!(matches!(
        resolver::resolve(&cfg, "b=js"),
        Err(ResolveError::Redirect)
    ));
    assert!(matches!(
        resolver::resolve(&cfg, "f="),
        Err(ResolveError::Empty)
    ));
    let source = resolver::resolve(&cfg, "f=css/source.less").unwrap();
    assert_eq!(source.kind, Kind::Css);
    assert!(source.sources[0].compiled.is_none());
}

#[test]
fn php_query_decoding_keeps_unicode_and_escaped_punctuation() {
    let (_fixture, cfg) = assets();
    let found =
        resolver::resolve(&cfg, "b=js&f=old.js&f=%E4%BD%A0%E5%A5%BD%20%2B%20%25.js").unwrap();
    assert_eq!(found.sources.len(), 1);
    assert_eq!(found.sources[0].logical, "/js/你好 + %.js");
}

#[cfg(unix)]
#[test]
fn symlink_target_outside_the_allowed_directory_is_unavailable() {
    let (fixture, mut cfg) = assets();
    cfg.allow_dirs = vec!["//js".into()];
    let outside = fixture.path().join("separate");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("script.js"), "void 0;").unwrap();
    std::os::unix::fs::symlink(outside.join("script.js"), cfg.doc_root.join("js/linked.js"))
        .unwrap();
    assert!(matches!(
        resolver::resolve(&cfg, "b=js&f=linked.js"),
        Err(ResolveError::BadRequest)
    ));
}

#[test]
fn canonical_snapshot_resolves_document_files_and_a_configured_alias() {
    let (fixture, mut cfg) = assets();
    let shared_assets = fixture.path().join("shared");
    fs::create_dir(&shared_assets).unwrap();
    fs::write(shared_assets.join("sprite.css"), ".icon{width:1em}").unwrap();
    cfg.doc_root = fs::canonicalize(&cfg.doc_root).unwrap();
    cfg.allow_dirs = vec!["//".into()];
    cfg.symlinks.insert(
        "//assets/vendor".into(),
        fs::canonicalize(&shared_assets).unwrap(),
    );
    let selection = resolver::resolve(&cfg, "f=css/basic.css,assets/vendor/sprite.css").unwrap();
    assert_eq!(selection.kind, Kind::Css);
    assert_eq!(
        selection.sources[0].path,
        cfg.doc_root.join("css/basic.css")
    );
    assert_eq!(
        selection.sources[1].path,
        cfg.symlinks["//assets/vendor"].join("sprite.css")
    );
    assert_eq!(selection.sources[1].logical, "/assets/vendor/sprite.css");
}

#[test]
fn static_request_redirects_to_current_generation_then_reuses_the_artifact() {
    let (_fixture, mut cfg) = assets();
    cfg.enable_static = true;
    cfg.groups.insert("shell".into(), vec!["//js/a.js".into()]);
    fs::create_dir(cfg.static_dir.join("123")).unwrap();
    let uri: Uri = "/min/static/45/g=shell".parse().unwrap();
    let headers = HeaderMap::new();
    let response = static_service::serve(&cfg, &uri, &headers, |_| unreachable!()).unwrap();
    assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
    let location = response
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(location, "/min/static/123/g=shell&z=.js");
    let uri: Uri = location.parse().unwrap();
    let response = static_service::serve(&cfg, &uri, &headers, |selection| {
        fs::read(&selection.sources[0].path).map_err(|_| StyleError::Unsupported)
    })
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = static_service::serve(&cfg, &uri, &headers, |_| unreachable!()).unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CACHE_CONTROL).unwrap(),
        "max-age=31536000"
    );
}

#[test]
fn static_request_rejects_repeated_parameters_and_missing_files() {
    let (_fixture, mut cfg) = assets();
    cfg.enable_static = true;
    for (url, status) in [
        (
            "/min/static/123/f=js/a.js&f=js/b.js",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/min/static/123/f=js/missing.js,js/a.js",
            StatusCode::BAD_REQUEST,
        ),
        ("/min/static/123/f=js/missing.js", StatusCode::NOT_FOUND),
    ] {
        let uri = url.parse().unwrap();
        let response =
            static_service::serve(&cfg, &uri, &HeaderMap::new(), |_| unreachable!()).unwrap();
        assert_eq!(response.status(), status, "{url}");
    }
}

#[test]
fn bare_static_directory_redirects_with_its_unchanged_query() {
    let (_fixture, cfg) = assets();
    let uri = "/min/static?f=foo%2Cbar.js&b=js".parse().unwrap();
    let response =
        static_service::serve(&cfg, &uri, &HeaderMap::new(), |_| unreachable!()).unwrap();
    assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        response.headers().get(header::LOCATION).unwrap(),
        "/min/static/?f=foo%2Cbar.js&b=js"
    );
}

#[test]
fn existing_mixed_static_group_uses_legacy_php_but_invalid_sources_keep_their_status() {
    let (_fixture, mut cfg) = assets();
    cfg.enable_static = true;
    cfg.groups.insert(
        "mixed".into(),
        vec!["//js/a.js".into(), "//css/basic.css".into()],
    );
    cfg.groups.insert(
        "incomplete".into(),
        vec![
            "//js/a.js".into(),
            "//css/basic.css".into(),
            "//css/missing.css".into(),
        ],
    );
    fs::create_dir(cfg.static_dir.join("123")).unwrap();
    let headers = HeaderMap::new();
    let uri = "/min/static/123/g=mixed&z=.js".parse().unwrap();
    assert!(static_service::serve(&cfg, &uri, &headers, |_| unreachable!()).is_none());
    for (uri, status) in [
        ("/min/static/123/g=incomplete", StatusCode::BAD_REQUEST),
        ("/min/static/123/g=unknown", StatusCode::NOT_FOUND),
        (
            "/min/static/123/f=js/a.js,css/basic.css",
            StatusCode::NOT_FOUND,
        ),
    ] {
        let response =
            static_service::serve(&cfg, &uri.parse().unwrap(), &headers, |_| unreachable!())
                .unwrap();
        assert_eq!(response.status(), status, "{uri}");
    }
}

#[test]
fn static_generation_error_allows_php_fallback_and_persists_no_body() {
    let (_fixture, mut cfg) = assets();
    cfg.enable_static = true;
    fs::create_dir(cfg.static_dir.join("123")).unwrap();
    let uri = "/min/static/123/f=js/a.js".parse().unwrap();
    let headers = HeaderMap::new();
    let response = static_service::serve(&cfg, &uri, &headers, |selection| {
        assert_eq!(selection.sources[0].logical, "/js/a.js");
        Err(StyleError::Unsupported)
    });
    assert!(response.is_none());
    assert!(cfg
        .static_dir
        .join("123")
        .read_dir()
        .unwrap()
        .next()
        .is_none());

    let response = static_service::serve(&cfg, &uri, &headers, |selection| {
        fs::read(&selection.sources[0].path).map_err(|_| StyleError::Unsupported)
    })
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[test]
fn static_redirect_preserves_encoded_commas_and_parameter_order() {
    let (_fixture, mut cfg) = assets();
    cfg.enable_static = true;
    fs::create_dir(cfg.static_dir.join("123")).unwrap();
    let uri = "/min/static/45/f=a.js%2Cb.js&b=js".parse().unwrap();
    let headers = HeaderMap::new();
    let response = static_service::serve(&cfg, &uri, &headers, |_| unreachable!()).unwrap();
    assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY);
    let location = response.headers().get(header::LOCATION).unwrap();
    assert_eq!(location, "/min/static/123/f=a.js%2Cb.js&b=js&z=.js");
    let canonical = location.to_str().unwrap().parse().unwrap();
    let served = static_service::serve(&cfg, &canonical, &headers, |selection| {
        let files: Vec<_> = selection
            .sources
            .iter()
            .map(|item| item.logical.as_str())
            .collect();
        assert_eq!(files, ["/js/a.js", "/js/b.js"]);
        Ok(b"/* static bundle */".to_vec())
    })
    .unwrap();
    assert_eq!(served.status(), StatusCode::OK);
}

#[test]
fn static_style_dependency_denied_never_falls_back() {
    let (_fixture, mut cfg) = assets();
    cfg.enable_static = true;
    cfg.allow_dirs.push("//css".into());
    fs::write(
        cfg.doc_root.join("css/blocked.scss"),
        "@import \"../js/forbidden.scss\"; .demo { color: red; }",
    )
    .unwrap();
    fs::write(
        cfg.doc_root.join("js/forbidden.scss"),
        ".private { color: blue; }",
    )
    .unwrap();
    fs::create_dir(cfg.static_dir.join("123")).unwrap();
    let uri = "/min/static/123/f=css/blocked.scss&z=.css".parse().unwrap();
    let styles = Styles::new(1024 * 1024);
    let response = static_service::serve(&cfg, &uri, &HeaderMap::new(), |selection| {
        let mut selection = selection.clone();
        styles.compile(&cfg, &mut selection)?;
        Ok("/* 应拒绝此次生成 */".as_bytes().to_vec())
    })
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(cfg
        .static_dir
        .join("123")
        .read_dir()
        .unwrap()
        .next()
        .is_none());
}

#[tokio::test]
async fn cached_static_resource_returns_gzip_and_honors_if_none_match() {
    let (_fixture, cfg) = assets();
    let current = cfg.static_dir.join("123");
    fs::create_dir(&current).unwrap();
    let legacy_path = current.join("f=test.js");
    let expected = b"globalThis.app = 1;";
    fs::write(legacy_path, expected).unwrap();
    let uri: Uri = "/min/static/123/f=test.js".parse().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
    let response = static_service::serve(&cfg, &uri, &headers, |_| unreachable!()).unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CONTENT_ENCODING).unwrap(),
        "gzip"
    );
    headers.insert(
        header::IF_NONE_MATCH,
        response.headers().get(header::ETAG).unwrap().clone(),
    );
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let mut decoded = Vec::new();
    GzDecoder::new(bytes.as_ref())
        .read_to_end(&mut decoded)
        .unwrap();
    assert_eq!(decoded, expected);
    let response = static_service::serve(&cfg, &uri, &headers, |_| unreachable!()).unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
}
