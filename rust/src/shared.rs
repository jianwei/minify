use crate::{resolver::Selection, Config};
use axum::body::Bytes;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const NAMESPACE: &str = "shared-v1";

/// 三语言共享的磁盘产物缓存，文件内容为原始产物字节。
pub struct SharedDisk {
    directory: PathBuf,
}

impl SharedDisk {
    pub fn new(root: &Path) -> Option<Self> {
        let directory = root.join(NAMESPACE);
        fs::create_dir_all(&directory).ok()?;
        Some(Self { directory })
    }

    pub fn read(&self, key: &str, gzip: bool) -> Option<Bytes> {
        fs::read(self.directory.join(format!("{key}{}.cache", if gzip { ".gz" } else { "" })))
            .ok()
            .map(Bytes::from)
    }

    pub fn write(&self, key: &str, gzip: bool, body: &[u8]) {
        if fs::create_dir_all(&self.directory).is_err() {
            return;
        }
        let target = self.directory.join(format!("{key}{}.cache", if gzip { ".gz" } else { "" }));
        let temporary = self
            .directory
            .join(format!(".part-{}-{}", std::process::id(), random_suffix()));
        let result = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temporary)?;
            file.write_all(body)?;
            fs::rename(&temporary, &target)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
    }
}

fn random_suffix() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos())
}

/// 计算 PHP、Rust、C++ 共用的缓存键。
pub fn key(cfg: &Config, selection: &Selection) -> Option<String> {
    let mut fields = Vec::new();
    fields.push("minify-shared-v1".to_owned());
    fields.push(match selection.kind {
        crate::Kind::Js => "js".to_owned(),
        crate::Kind::Css => "css".to_owned(),
    });
    fields.push(cfg.encode_level.to_string());
    fields.push(if cfg.concat_only { "1" } else { "0" }.to_owned());
    fields.push(if cfg.rewrite_css_uris { "1" } else { "0" }.to_owned());
    fields.push(if cfg.bubble_css_imports { "1" } else { "0" }.to_owned());
    fields.push(cfg.charset.clone());
    fields.push(if selection.missing { "1" } else { "0" }.to_owned());
    fields.push(selection.sources.len().to_string());
    for source in &selection.sources {
        let public_dir = if selection.kind == crate::Kind::Css {
            crate::transform::public_directory(&source.path, cfg).ok()?
        } else {
            String::new()
        };
        fields.push(source.path.to_string_lossy().into_owned());
        fields.push(public_dir);
        fields.push(if source.skip { "1" } else { "0" }.to_owned());
        fields.push(source.stamp.device.to_string());
        fields.push(source.stamp.inode.to_string());
        fields.push(source.stamp.len.to_string());
        fields.push(source.mtime.to_string());
        fields.push(source.stamp.changed.0.to_string());
    }
    let mut data = Vec::new();
    for field in fields {
        let bytes = field.as_bytes();
        data.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        data.extend_from_slice(bytes);
    }
    let digest = Sha256::digest(&data);
    Some(hex(&digest))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}
