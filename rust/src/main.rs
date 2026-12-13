use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    Router,
};
use minify_service::{
    cache::{self, ArtifactCache, Failure},
    compat::{self, Compat},
    protocol,
    resolver::{self, ResolveError},
    static_service,
    styles::{StyleError, Styles},
    Config,
};
use std::sync::Arc;
use tokio::task::block_in_place;
use tokio::{net::TcpListener, signal, sync::Semaphore};

struct Service {
    cfg: Config,
    artifacts: ArtifactCache,
    styles: Styles,
    php: Compat,
    workers: Arc<Semaphore>,
}

impl Service {
    fn new(cfg: Config) -> Result<Self, String> {
        Ok(Self {
            php: Compat::new(cfg.compat_origin.as_deref())?,
            artifacts: ArtifactCache::new(&cfg),
            styles: Styles::new(cfg.memory_mib.saturating_mul(1024 * 1024) / 4),
            workers: Arc::new(Semaphore::new(cfg.workers)),
            cfg,
        })
    }

    /// None 仅表示交给配置好的 PHP 服务，错误 URL 在当前入口终止。
    fn handle(&self, uri: &Uri, headers: &HeaderMap) -> Option<Response> {
        if uri.path().starts_with("/min/builder") {
            if self.php.enabled()
                && (self.cfg.enable_builder || self.cfg.compat_only)
                && matches!(
                    uri.path(),
                    "/min/builder/"
                        | "/min/builder/index.php"
                        | "/min/builder/ocCheck.php"
                        | "/min/builder/test.php"
                )
            {
                return None;
            }
            return compat::builder(&self.cfg, uri);
        }
        let is_static = uri.path() == "/min/static" || uri.path().starts_with("/min/static/");
        if self.cfg.compat_only && !is_static {
            return None;
        }
        let Ok(cfg) = self.cfg.snapshot() else {
            return Some(protocol::error(StatusCode::SERVICE_UNAVAILABLE));
        };
        if is_static {
            return block_in_place(|| {
                static_service::serve(&cfg, uri, headers, |selection| {
                    // static/gen.php 调用 Minify::combine，使用库默认的转换选项。
                    let defaults = Config {
                        doc_root: cfg.doc_root.clone(),
                        symlinks: cfg.symlinks.clone(),
                        ..Config::default()
                    };
                    let mut selection = selection.clone();
                    self.styles.compile(&cfg, &mut selection)?;
                    cache::render(&defaults, &selection, false).map_err(|_| StyleError::Unsupported)
                })
            });
        }
        let Some(query) = resolver::query(uri) else {
            return Some(StatusCode::NOT_FOUND.into_response());
        };
        let mut selection = match resolver::resolve(&cfg, &query) {
            Ok(value) => value,
            Err(ResolveError::Redirect) => {
                return Some(protocol::redirect(if cfg.enable_builder {
                    "builder/"
                } else {
                    "/"
                }))
            }
            Err(ResolveError::Empty) => return Some(protocol::no_sources_specified()),
            Err(ResolveError::BadRequest) => return Some(protocol::error(StatusCode::BAD_REQUEST)),
            Err(ResolveError::Compat) => return None,
        };
        // 先检查导入的样式，再判断 304。仅修改局部文件时主文件时间可以不变。
        if Styles::required(&selection) {
            match block_in_place(|| self.styles.compile(&cfg, &mut selection)) {
                Ok(()) => {}
                Err(StyleError::Denied) => return Some(protocol::error(StatusCode::BAD_REQUEST)),
                Err(StyleError::Unsupported) => return None,
            }
        }
        let raw = uri.path_and_query().map_or("/", |part| part.as_str());
        let debug = protocol::debug(&cfg, headers, raw, &query);
        if let Some(response) = protocol::conditional(&cfg, headers, &query, selection.mtime, debug)
        {
            return Some(response);
        }
        let gzip = protocol::gzip(&cfg, headers);
        let cached = if debug {
            None
        } else {
            self.artifacts.memory_hit(&cfg, &selection, gzip)
        };
        let body = match cached {
            Some(body) => Ok(body),
            None => block_in_place(|| self.artifacts.get(&cfg, &selection, gzip, debug)),
        };
        match body {
            Ok(body) => Some(protocol::respond(
                &cfg,
                headers,
                &query,
                selection.kind,
                selection.mtime,
                debug,
                body,
            )),
            Err(Failure::Unsupported) => None,
            Err(Failure::Changed) => Some(protocol::error(StatusCode::SERVICE_UNAVAILABLE)),
            Err(Failure::Encoding) => Some(protocol::error(StatusCode::INTERNAL_SERVER_ERROR)),
        }
    }
}

async fn dispatch(State(service): State<Arc<Service>>, request: Request) -> Response {
    let Ok(permit) = service.workers.clone().acquire_owned().await else {
        return protocol::error(StatusCode::SERVICE_UNAVAILABLE);
    };
    let result = service.handle(request.uri(), request.headers());
    drop(permit);
    match result {
        Some(response) => response,
        None => service.php.forward(request).await,
    }
}

async fn shutdown() {
    let mut terminate =
        signal::unix::signal(signal::unix::SignalKind::terminate()).expect("无法监听 SIGTERM");
    tokio::select! {
        _ = signal::ctrl_c() => {},
        _ = terminate.recv() => {},
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::load()?;
    let listener = TcpListener::bind(cfg.listen).await?;
    let service = Arc::new(Service::new(cfg)?);
    eprintln!(
        "Minify 监听 {}，并发 {}，共享缓存 {:?}，PHP 回退服务{}",
        listener.local_addr()?,
        service.cfg.workers,
        service.cfg.shared_cache_dir,
        if service.php.enabled() {
            "已配置"
        } else {
            "未配置"
        }
    );
    let app = Router::new().fallback(dispatch).with_state(service);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(8 * 1024 * 1024)
        .build()?
        .block_on(run())
}
