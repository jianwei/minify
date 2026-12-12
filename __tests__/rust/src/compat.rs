use std::{
    fs,
    io::{Read, Write},
};

use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    response::{IntoResponse, Response},
    Router,
};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use minify_service::{
    compat::{builder, Compat},
    static_service, Config,
};
use tokio::net::TcpListener;

async fn legacy_server(request: Request) -> Response {
    assert_eq!(request.uri(), "/min/f=test%2Eless&1234");
    assert_eq!(request.headers()[header::AUTHORIZATION], "Digest fixture");
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(b"a{color:#fff}").unwrap();
    let mut response = (StatusCode::OK, encoder.finish().unwrap()).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    headers.append(header::SET_COOKIE, HeaderValue::from_static("a=1"));
    headers.append(header::SET_COOKIE, HeaderValue::from_static("b=2"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("x-temporary"));
    headers.insert("x-temporary", HeaderValue::from_static("fixture"));
    response
}

#[tokio::test]
async fn forwarding_keeps_encoded_path_auth_and_response_headers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(legacy_server);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let proxy = Compat::new(Some(&origin)).unwrap();
    let request = Request::builder()
        .uri("http://example.invalid/min/f=test%2Eless&1234")
        .header(header::AUTHORIZATION, "Digest fixture")
        .body(Body::empty())
        .unwrap();
    let response = proxy.forward(request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
    assert_eq!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect::<Vec<_>>(),
        ["a=1", "b=2"]
    );
    assert!(!response.headers().contains_key("x-temporary"));
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    let mut decoded = String::new();
    GzDecoder::new(body.as_ref())
        .read_to_string(&mut decoded)
        .unwrap();
    assert_eq!(decoded, "a{color:#fff}");
    server.abort();
}

#[tokio::test]
async fn forwarding_rejects_paths_outside_fixed_routes() {
    let proxy = Compat::new(Some("http://127.0.0.1")).unwrap();
    let request = Request::builder()
        .uri("/min/compat/export-config.php")
        .body(Body::empty())
        .unwrap();
    assert_eq!(proxy.forward(request).await.status(), StatusCode::NOT_FOUND);
    assert!(Compat::new(Some("http://127.0.0.1/other")).is_err());
}

#[tokio::test]
async fn builder_requires_php_for_enabled_ui_and_check() {
    let path: Uri = "/min/builder/".parse().unwrap();
    let disabled = Config::default();
    let response = builder(&disabled, &path).unwrap();
    assert!(to_bytes(response.into_body(), 4096)
        .await
        .unwrap()
        .starts_with(b"This application is not enabled."));

    let open = Config {
        enable_builder: true,
        builder_auth: false,
        ..Config::default()
    };
    assert!(builder(&open, &path).is_none());
    let check: Uri = "/min/builder/ocCheck.php?hello=1".parse().unwrap();
    assert!(builder(&open, &check).is_none());
}

#[tokio::test]
async fn builder_serves_only_deployed_assets_without_php() {
    let doc_root = tempfile::tempdir().unwrap();
    let assets = doc_root.path().join("min/builder");
    fs::create_dir_all(&assets).unwrap();
    fs::write(assets.join("rewriteTest.js"), b"1").unwrap();
    let local = Config {
        doc_root: doc_root.path().to_owned(),
        ..Config::default()
    };
    let path: Uri = "/min/builder/rewriteTest.js".parse().unwrap();
    let response = builder(&local, &path).unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/javascript"
    );
    let content = to_bytes(response.into_body(), 1024).await.unwrap();
    assert_eq!(content.as_ref(), b"1");

    let missing: Uri = "/min/builder/_index.js".parse().unwrap();
    assert_eq!(
        builder(&local, &missing).unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let template: Uri = "/min/builder/config.php".parse().unwrap();
    assert!(builder(&local, &template).is_none());

    #[cfg(unix)]
    {
        let private = doc_root.path().join("config.php");
        fs::write(&private, b"<?php return 1;").unwrap();
        std::os::unix::fs::symlink(&private, assets.join("_index.js")).unwrap();
        assert_eq!(
            builder(&local, &missing).unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }

    let remote = Config {
        compat_origin: Some("http://127.0.0.1:8090".to_owned()),
        ..local
    };
    assert!(builder(&remote, &path).is_none());
}

#[tokio::test]
async fn compat_static_prefers_published_content_and_forwards_only_cache_misses() {
    let fixtures = tempfile::tempdir().unwrap();
    let static_dir = fixtures.path().join("static");
    let generation = static_dir.join("123");
    fs::create_dir_all(&generation).unwrap();
    fs::write(generation.join("f=legacy.css"), b"a{color:#111}").unwrap();
    let source = fixtures.path().join("legacy.css");
    fs::write(&source, b"a{color:#222}").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let upstream = Router::new().fallback(|request: Request| async move {
        assert_eq!(request.uri(), "/min/static/123/f=fallback.css");
        (StatusCode::OK, "a{color:#333}")
    });
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let cfg = Config {
        doc_root: fixtures.path().to_owned(),
        static_dir,
        compat_only: true,
        enable_static: true,
        compat_origin: Some(origin.clone()),
        ..Config::default()
    };
    let proxy = Compat::new(Some(&origin)).unwrap();

    let published: Uri = "/min/static/123/f=legacy.css".parse().unwrap();
    let headers = HeaderMap::new();
    let first = static_service::serve(&cfg, &published, &headers, |_| unreachable!()).unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.headers()[header::CACHE_CONTROL], "max-age=31536000");
    assert_eq!(
        to_bytes(first.into_body(), 1024).await.unwrap(),
        "a{color:#111}"
    );

    fs::write(&source, b"a{color:#444}").unwrap();
    let after_edit = static_service::serve(&cfg, &published, &headers, |_| unreachable!()).unwrap();
    assert_eq!(
        to_bytes(after_edit.into_body(), 1024).await.unwrap(),
        "a{color:#111}"
    );

    let missing: Uri = "/min/static/123/f=fallback.css".parse().unwrap();
    let request = Request::builder()
        .uri(missing.clone())
        .body(Body::empty())
        .unwrap();
    assert!(static_service::serve(&cfg, &missing, &headers, |_| unreachable!()).is_none());
    let forwarded = proxy.forward(request).await;
    assert_eq!(forwarded.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(forwarded.into_body(), 1024).await.unwrap(),
        "a{color:#333}"
    );
    server.abort();
}
