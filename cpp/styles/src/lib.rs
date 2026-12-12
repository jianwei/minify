//! C++ 入口复用原生预处理器的导入规则与缓存。普通 JS/CSS 不经过此接口。
use minify_service::{resolver, styles::{StyleError, Styles}, Config};
use std::{ffi::{c_char, c_void, CStr}, panic::catch_unwind, sync::OnceLock};

type Write = extern "C" fn(*mut c_void, *const u8, usize, u64) -> bool;

fn compile(path: &str, write: Write, context: *mut c_void) -> Result<(), StyleError> {
    static ENGINE: OnceLock<(Config, Styles)> = OnceLock::new();
    if ENGINE.get().is_none() {
        let mut cfg = Config::load().map_err(|_| StyleError::Denied)?;
        cfg.groups.clear();
        let styles = Styles::new(cfg.memory_mib.saturating_mul(1024 * 1024) / 4);
        let _ = ENGINE.set((cfg, styles));
    }
    let (base, styles) = ENGINE.get().ok_or(StyleError::Denied)?;
    let mut cfg = base.snapshot().map_err(|_| StyleError::Denied)?.into_owned();
    // C++ 已展开组合，仅对单个规范路径重新检查目录并跟踪其依赖。
    cfg.groups.insert("entry".into(), vec![path.into()]);
    let mut selected = resolver::resolve(&cfg, "g=entry").map_err(|_| StyleError::Denied)?;
    if selected.sources.len() != 1 || selected.sources[0].path != std::path::Path::new(path) {
        return Err(StyleError::Denied);
    }
    styles.compile(&cfg, &mut selected)?;
    let css = selected.sources[0].compiled.as_ref().ok_or(StyleError::Denied)?;
    if !write(context, css.as_ptr(), css.len(), selected.mtime) {
        return Err(StyleError::Denied);
    }
    Ok(())
}

/// # Safety
/// path 是 NUL 结尾的规范绝对路径。回调必须在返回前复制借用数据且不能抛出异常。
#[no_mangle]
pub unsafe extern "C" fn compile_minify_style(path: *const c_char, write: Write, context: *mut c_void) -> i32 {
    match catch_unwind(|| {
        let path = unsafe { CStr::from_ptr(path) }.to_str().map_err(|_| StyleError::Denied)?;
        compile(path, write, context)
    }) {
        Ok(Ok(())) => 0,
        Ok(Err(StyleError::Unsupported)) => 1,
        _ => 2,
    }
}

/// # Safety
/// 用于读写已有静态目录。query 可读 len 字节，output 至少有 64 字节可写空间。
#[no_mangle]
pub unsafe extern "C" fn static_cache_name(query: *const u8, len: usize, output: *mut u8) {
    let bytes = unsafe { std::slice::from_raw_parts(query, len) };
    let name = blake3::hash(bytes).to_hex();
    unsafe { std::ptr::copy_nonoverlapping(name.as_ptr(), output, 64); }
}
