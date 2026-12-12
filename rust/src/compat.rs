use std::{fs, path::Path, time::Duration};

use axum::{
    body::Body,
    extract::Request,
    http::{
        header::{self, HeaderName},
        uri::Authority,
        HeaderMap, StatusCode, Uri, Version,
    },
    response::{IntoResponse, Response},
};
use hyper_util::{
    client::legacy::connect::HttpConnector, client::legacy::Client, rt::TokioExecutor,
};

use crate::Config;

const PHP_TIMEOUT: Duration = Duration::from_secs(30);
const BUILDER_DISABLED: &str =
    "This application is not enabled. See https://github.com/mrclay/minify/blob/master/docs/BuilderApp.wiki.md";
const UTF8_HTML: &str = "text/html; charset=utf-8";
const UTF8_TEXT: &str = "text/plain; charset=utf-8";

pub struct Compat {
    client: Client<HttpConnector, Body>,
    origin: Option<Authority>,
}

impl Compat {
    pub fn new(origin: Option<&str>) -> Result<Self, String> {
        let origin = origin.map(parse_origin).transpose()?;
        let client = Client::builder(TokioExecutor::new()).build_http();
        Ok(Self { client, origin })
    }

    pub fn enabled(&self) -> bool {
        self.origin.is_some()
    }

    pub async fn forward(&self, mut request: Request) -> Response {
        if !is_legacy_route(request.uri().path()) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let Some(origin) = &self.origin else {
            return backend_unavailable();
        };

        let Some(path) = request.uri().path_and_query().cloned() else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let Ok(uri) = Uri::builder()
            .scheme("http")
            .authority(origin.clone())
            .path_and_query(path)
            .build()
        else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        *request.uri_mut() = uri;
        *request.version_mut() = Version::HTTP_11;
        remove_hop_headers(request.headers_mut());

        match tokio::time::timeout(PHP_TIMEOUT, self.client.request(request)).await {
            Ok(Ok(mut response)) => {
                remove_hop_headers(response.headers_mut());
                response.map(Body::new)
            }
            Ok(Err(_)) => backend_unavailable(),
            Err(_) => StatusCode::GATEWAY_TIMEOUT.into_response(),
        }
    }
}

fn parse_origin(origin: &str) -> Result<Authority, String> {
    let uri = origin
        .parse::<Uri>()
        .map_err(|_| "PHP 兼容地址必须是 HTTP 源站".to_owned())?;
    if uri.scheme_str() != Some("http") || uri.path() != "/" || uri.query().is_some() {
        return Err("PHP 兼容地址只接受 http://host[:port]".to_owned());
    }
    let authority = uri
        .authority()
        .filter(|authority| !authority.host().is_empty() && !authority.as_str().contains('@'))
        .ok_or_else(|| "PHP 兼容地址缺少有效主机".to_owned())?;
    Ok(authority.to_owned())
}

fn backend_unavailable() -> Response {
    (StatusCode::BAD_GATEWAY, "PHP 兼容服务不可用").into_response()
}

fn is_legacy_route(path: &str) -> bool {
    matches!(
        path,
        "/min"
            | "/min/"
            | "/min/index.php"
            | "/min/builder"
            | "/min/builder/"
            | "/min/builder/index.php"
            | "/min/builder/ocCheck.php"
            | "/min/builder/test.php"
            | "/min/static"
    ) || builder_asset(path).is_some()
        || ["/min/f=", "/min/b=", "/min/g=", "/min/static/"]
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

fn remove_hop_headers(headers: &mut HeaderMap) {
    let nominated: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in nominated {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "proxy-connection",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

pub fn builder(cfg: &Config, uri: &Uri) -> Option<Response> {
    let response = match uri.path() {
        "/min/builder" => {
            let location = match uri.query() {
                Some(query) => format!("/min/builder/?{query}"),
                None => "/min/builder/".to_owned(),
            };
            (
                StatusCode::MOVED_PERMANENTLY,
                [(header::LOCATION, location)],
            )
                .into_response()
        }
        "/min/builder/" | "/min/builder/index.php" | "/min/builder/ocCheck.php"
            if cfg.enable_builder =>
        {
            return None;
        }
        "/min/builder/" | "/min/builder/index.php" => {
            ([(header::CONTENT_TYPE, UTF8_TEXT)], BUILDER_DISABLED).into_response()
        }
        "/min/builder/ocCheck.php" => {
            (StatusCode::FOUND, [(header::LOCATION, "/")]).into_response()
        }
        "/min/builder/test.php" => ([(header::CONTENT_TYPE, UTF8_HTML)], "").into_response(),
        asset => {
            let name = builder_asset(asset)?;
            if cfg.compat_origin.is_some() {
                return None;
            }
            match read_builder_asset(&cfg.doc_root, name) {
                Some(bytes) => {
                    ([(header::CONTENT_TYPE, "application/javascript")], bytes).into_response()
                }
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    };
    Some(response)
}

fn builder_asset(path: &str) -> Option<&str> {
    let name = path.strip_prefix("/min/builder/")?;
    matches!(
        name,
        "_index.js" | "bm.js" | "bm2.js" | "jquery-1.12.4.min.js" | "rewriteTest.js"
    )
    .then_some(name)
}

fn read_builder_asset(doc_root: &Path, name: &str) -> Option<Vec<u8>> {
    let directory = fs::canonicalize(doc_root.join("min/builder")).ok()?;
    let asset = directory.join(name);
    if !fs::symlink_metadata(&asset).ok()?.is_file() {
        return None;
    }
    fs::read(asset).ok()
}
