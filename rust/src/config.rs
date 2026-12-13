use regex::Regex;
use serde::Deserialize;
use std::{borrow::Cow, collections::BTreeMap, env, fs, net::SocketAddr, path::PathBuf};

pub const NO_MIN_PATTERN: &str = r"(?i)[-.]min\.[a-z]+$";

/// 从部署文件读取。未配置的选项与本项目的 config.php 对齐。
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub listen: SocketAddr,
    pub doc_root: PathBuf,
    pub cache_dir: PathBuf,
    pub static_dir: PathBuf,
    pub allow_dirs: Vec<PathBuf>,
    pub symlinks: BTreeMap<String, PathBuf>,
    pub groups: BTreeMap<String, Vec<String>>,
    pub groups_only: bool,
    pub enable_static: bool,
    pub enable_builder: bool,
    pub builder_auth: bool,
    pub allow_debug: bool,
    pub concat_only: bool,
    pub no_min_pattern: Option<String>,
    pub uploader_hours_behind: i64,
    pub rewrite_css_uris: bool,
    pub bubble_css_imports: bool,
    pub max_age: u64,
    pub encode_output: bool,
    pub encode_level: u32,
    pub is_public: bool,
    pub invalidate: bool,
    pub charset: String,
    pub compat_origin: Option<String>,
    pub compat_only: bool,
    pub workers: usize,
    pub memory_mib: u64,
    pub disk_mib: u64,
    pub shared_cache_dir: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: ([0, 0, 0, 0], 8080).into(),
            doc_root: "/var/www/html".into(),
            cache_dir: "/opt/tuniu/minify_cache".into(),
            static_dir: PathBuf::new(),
            allow_dirs: Vec::new(),
            symlinks: BTreeMap::new(),
            groups: BTreeMap::new(),
            groups_only: false,
            enable_static: false,
            enable_builder: false,
            builder_auth: true,
            allow_debug: false,
            concat_only: false,
            no_min_pattern: Some(NO_MIN_PATTERN.to_owned()),
            uploader_hours_behind: 0,
            rewrite_css_uris: true,
            bubble_css_imports: false,
            max_age: 1800,
            encode_output: true,
            encode_level: 9,
            is_public: true,
            invalidate: false,
            charset: "utf-8".to_owned(),
            compat_origin: None,
            compat_only: false,
            workers: std::thread::available_parallelism().map_or(2, usize::from),
            memory_mib: 64,
            disk_mib: 1024,
            shared_cache_dir: None,
        }
    }
}

impl Config {
    pub fn load() -> Result<Self, String> {
        let mut cfg = match env::var_os("MINIFY_CONFIG") {
            None => Self::default(),
            Some(path) => {
                let config = fs::read(&path).map_err(|e| format!("读取配置 {path:?} 失败，{e}"))?;
                serde_json::from_slice(&config).map_err(|e| format!("配置不正确，{e}"))?
            }
        };
        if let Ok(value) = env::var("MINIFY_LISTEN") {
            cfg.listen = value.parse().map_err(|_| "MINIFY_LISTEN 地址无效")?;
        }
        if let Some(root) = env::var_os("MINIFY_DOC_ROOT") {
            cfg.doc_root = root.into();
        }
        if let Some(path) = env::var_os("MINIFY_CACHE_DIR") {
            cfg.cache_dir = path.into();
        }
        if let Some(path) = env::var_os("MINIFY_SHARED_CACHE") {
            cfg.shared_cache_dir = Some(path.into());
        }
        if let Ok(origin) = env::var("MINIFY_PHP_ORIGIN") {
            cfg.compat_origin = Some(origin);
        }
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&mut self) -> Result<(), String> {
        if !(1..=1024).contains(&self.workers) || self.encode_level > 9 {
            return Err("workers 必须在 1 至 1024 之间，encode_level 必须在 0 至 9 之间".into());
        }
        if self.max_age > 253_402_300_799 || !self.charset.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("max_age 或 charset 无效".into());
        }
        if let Some(pattern) = &self.no_min_pattern {
            Regex::new(pattern).map_err(|e| format!("no_min_pattern 无效，{e}"))?;
        }
        if (self.compat_only || self.enable_builder) && self.compat_origin.is_none() {
            return Err("动态 PHP 配置和启用 Builder 需要 MINIFY_PHP_ORIGIN".into());
        }
        if !self.doc_root.is_dir() {
            return Err(format!("资源目录 {:?} 不存在", self.doc_root));
        }
        if self.shared_cache_dir.as_deref().is_some_and(|path| path.as_os_str().is_empty()) {
            self.shared_cache_dir = None;
        }
        if self.static_dir.as_os_str().is_empty() {
            self.static_dir = self.doc_root.join("min/static");
        }
        for (alias, target) in &self.symlinks {
            if !alias.starts_with("//") || !target.is_dir() {
                return Err(format!("无效的目录映射 {alias}"));
            }
        }
        if self.cache_dir.as_os_str().is_empty() && self.disk_mib > 0 {
            return Err("缓存目录不能为空".into());
        }
        Ok(())
    }

    /// 发布系统可以替换 current 软链接。单次请求中的校验、读取与 CSS 地址使用同一个根。
    pub fn snapshot(&self) -> std::io::Result<Cow<'_, Self>> {
        let mut cfg = Cow::Borrowed(self);
        let root = fs::canonicalize(&self.doc_root)?;
        if root != self.doc_root {
            cfg.to_mut().doc_root = root;
        }
        for (alias, path) in &self.symlinks {
            // 单个映射在发布过程中短暂缺失时，由解析器逐文件执行缺失处理。
            let Ok(target) = fs::canonicalize(path) else {
                continue;
            };
            if target != *path {
                cfg.to_mut().symlinks.insert(alias.clone(), target);
            }
        }
        Ok(cfg)
    }
}
