use std::{io::Write, time::Duration};

use axum::{
    body::Body,
    extract::Request,
    http::{
        header::{self, HeaderName, HeaderValue},
        uri::Authority,
        HeaderMap, StatusCode, Uri, Version,
    },
    response::{IntoResponse, Response},
};
use flate2::{write::DeflateEncoder, Compression};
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
        "/min/builder/" | "/min/builder/index.php" if cfg.enable_builder && cfg.builder_auth => {
            return None;
        }
        "/min/builder/" | "/min/builder/index.php" if cfg.enable_builder => {
            ([(header::CONTENT_TYPE, UTF8_HTML)], builder_html()).into_response()
        }
        "/min/builder/" | "/min/builder/index.php" => {
            ([(header::CONTENT_TYPE, UTF8_TEXT)], BUILDER_DISABLED).into_response()
        }
        "/min/builder/ocCheck.php" if !cfg.enable_builder => {
            (StatusCode::FOUND, [(header::LOCATION, "/")]).into_response()
        }
        "/min/builder/ocCheck.php" => builder_encoding_check(uri),
        "/min/builder/test.php" => ([(header::CONTENT_TYPE, UTF8_HTML)], "").into_response(),
        asset => {
            let bytes = builder_asset(asset)?;
            ([(header::CONTENT_TYPE, "application/javascript")], bytes).into_response()
        }
    };
    Some(response)
}

fn builder_html() -> String {
    let template = include_str!("../builder/index.php");
    let Some((_, template)) = template.split_once("\n?>\n") else {
        return String::new();
    };
    let Some((template, _)) = template.rsplit_once("\n<?php\n") else {
        return String::new();
    };
    let conditional_start = "<?php if ($symlinkOption): ?>";
    let conditional_end = "<?php endif; ?>";
    let Some((before, handler)) = template.split_once(conditional_start) else {
        return String::new();
    };
    let Some((_, after)) = handler.split_once(conditional_end) else {
        return String::new();
    };
    format!("{before}{after}").replace("<?php echo Minify::VERSION; ?>", "3")
}

fn builder_asset(path: &str) -> Option<&'static [u8]> {
    match path {
        "/min/builder/_index.js" => Some(include_bytes!("../builder/_index.js")),
        "/min/builder/bm.js" => Some(include_bytes!("../builder/bm.js")),
        "/min/builder/bm2.js" => Some(include_bytes!("../builder/bm2.js")),
        "/min/builder/jquery-1.12.4.min.js" => {
            Some(include_bytes!("../builder/jquery-1.12.4.min.js"))
        }
        "/min/builder/rewriteTest.js" => Some(include_bytes!("../builder/rewriteTest.js")),
        _ => None,
    }
}

fn builder_encoding_check(uri: &Uri) -> Response {
    let query = uri.query().unwrap_or_default();
    let hello = form_urlencoded::parse(query.as_bytes())
        .take(1000)
        .filter_map(|(key, value)| (key.trim_start_matches(' ') == "hello").then_some(value))
        .last();
    if hello.is_none_or(|value| value.is_empty() || value == "0") {
        return ([(header::CONTENT_TYPE, UTF8_TEXT)], "0").into_response();
    }
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    if encoder.write_all(&b"0123456789".repeat(500)).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let Ok(body) = encoder.finish() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(UTF8_HTML)),
            (
                header::CONTENT_ENCODING,
                HeaderValue::from_static("deflate"),
            ),
            (header::VARY, HeaderValue::from_static("Accept-Encoding")),
        ],
        body,
    )
        .into_response()
}
