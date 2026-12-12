//! 普通 JS 和 CSS 的生成在 C++ 完成。这里共享预处理器、可选配置正则和已有静态缓存命名。
use minify_service::{
    resolver,
    styles::{StyleError, Styles},
    Config,
};
use regex::Regex;
use std::{
    ffi::{c_char, c_void, CStr},
    panic::catch_unwind,
    sync::OnceLock,
};

type Write = extern "C" fn(*mut c_void, *const u8, usize, u64) -> bool;

fn compile(
    settings: &[u8],
    path: &str,
    write: Write,
    context: *mut c_void,
) -> Result<(), StyleError> {
    // 使用入口本次请求已经解析的根目录，避免切换发布软链接时打开另一版依赖。
    static ENGINE: OnceLock<Styles> = OnceLock::new();
    let mut cfg: Config = serde_json::from_slice(settings).map_err(|_| StyleError::Denied)?;
    let styles = ENGINE.get_or_init(|| Styles::new(cfg.memory_mib.saturating_mul(1024 * 1024) / 4));
    cfg.groups.insert("entry".into(), vec![path.into()]);
    let mut selected = resolver::resolve(&cfg, "g=entry").map_err(|_| StyleError::Denied)?;
    if selected.sources.len() != 1 || selected.sources[0].path != std::path::Path::new(path) {
        return Err(StyleError::Denied);
    }
    styles.compile(&cfg, &mut selected)?;
    let css = selected.sources[0]
        .compiled
        .as_ref()
        .ok_or(StyleError::Denied)?;
    if !write(context, css.as_ptr(), css.len(), selected.mtime) {
        return Err(StyleError::Denied);
    }
    Ok(())
}

/// # Safety
/// settings 和 path 均为 NUL 结尾字符串。回调必须在返回前复制借用数据且不能抛出异常。
#[no_mangle]
pub unsafe extern "C" fn compile_minify_style(
    settings: *const c_char,
    path: *const c_char,
    write: Write,
    context: *mut c_void,
) -> i32 {
    match catch_unwind(|| {
        let settings = unsafe { CStr::from_ptr(settings) }.to_bytes();
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|_| StyleError::Denied)?;
        compile(settings, path, write, context)
    }) {
        Ok(Ok(())) => 0,
        Ok(Err(StyleError::Unsupported)) => 1,
        _ => 2,
    }
}

/// # Safety
/// pattern 和 name 均为 NUL 结尾字符串。仅自定义 no_min_pattern 需要此接口。
#[no_mangle]
pub unsafe extern "C" fn minify_pattern(pattern: *const c_char, name: *const c_char) -> i32 {
    static CUSTOM: OnceLock<Regex> = OnceLock::new();
    catch_unwind(|| {
        let Ok(pattern) = unsafe { CStr::from_ptr(pattern) }.to_str() else {
            return -1;
        };
        let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
        if let Some(regex) = CUSTOM.get().filter(|r| r.as_str() == pattern) {
            return i32::from(regex.is_match(&name));
        }
        let Ok(regex) = Regex::new(pattern) else {
            return -1;
        };
        let result = regex.is_match(&name);
        let _ = CUSTOM.set(regex);
        i32::from(result)
    })
    .unwrap_or(-1)
}

/// # Safety
/// 用于读写已有静态目录。query 可读 len 字节，output 至少有 64 字节可写空间。
#[no_mangle]
pub unsafe extern "C" fn static_cache_name(query: *const u8, len: usize, output: *mut u8) {
    let bytes = unsafe { std::slice::from_raw_parts(query, len) };
    let name = blake3::hash(bytes).to_hex();
    unsafe { std::ptr::copy_nonoverlapping(name.as_ptr(), output, 64); }
}
