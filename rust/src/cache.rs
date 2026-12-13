use crate::{
    disk::Disk,
    resolver::{Selection, Source},
    transform::{self, Input},
    Config, Kind,
};
use axum::body::Bytes;
use blake3::{Hash, Hasher};
use flate2::{write::GzEncoder, Compression};
use moka::sync::Cache;
use std::{
    fs::{self, Metadata},
    io::Write,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

const MIB: u64 = 1024 * 1024;
const FORMAT: &[u8] = b"minify-rust-v2";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Changed,
    Unsupported,
    Encoding,
}

// 修改时间相同、长度不变的原地覆盖也会改变 ctime。仅用此索引省去热请求的源文件读取。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Stamp {
    pub(crate) device: u64,
    pub(crate) inode: u64,
    pub(crate) len: u64,
    pub(crate) modified: (i64, i64),
    pub(crate) changed: (i64, i64),
}

impl From<Metadata> for Stamp {
    fn from(meta: Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            len: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

pub(crate) fn stamp(path: &Path) -> Result<Stamp, Failure> {
    fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.is_file())
        .map(Stamp::from)
        .ok_or(Failure::Changed)
}

fn read_stable(path: &Path, before: Stamp) -> Result<Vec<u8>, Failure> {
    let bytes = fs::read(path).map_err(|_| Failure::Changed)?;
    if stamp(path)? != before || bytes.len() as u64 != before.len {
        return Err(Failure::Changed);
    }
    Ok(bytes)
}

struct Prepared {
    stamp: Stamp,
    digest: Hash,
    bytes: Option<Bytes>,
}

pub struct ArtifactCache {
    fingerprints: Cache<Stamp, Hash>,
    artifacts: Cache<Hash, Bytes>,
    disk: Disk,
    shared: Option<crate::shared::SharedDisk>,
    builds: AtomicUsize,
}

impl ArtifactCache {
    pub fn new(cfg: &Config) -> Self {
        Self {
            fingerprints: Cache::new(16_384),
            artifacts: Cache::builder()
                .weigher(|_, value: &Bytes| {
                    u32::try_from(value.len().saturating_add(128)).unwrap_or(u32::MAX)
                })
                .max_capacity(cfg.memory_mib.saturating_mul(MIB) / 4 * 3)
                .build(),
            disk: Disk::new(&cfg.cache_dir, if cfg.shared_cache_dir.is_some() { 0 } else { cfg.disk_mib.saturating_mul(MIB) }),
            shared: cfg
                .shared_cache_dir
                .as_deref()
                .and_then(crate::shared::SharedDisk::new),
            builds: AtomicUsize::new(0),
        }
    }

    pub fn build_count(&self) -> usize {
        self.builds.load(Ordering::Relaxed)
    }

    fn prepare(&self, source: &Source) -> Result<Prepared, Failure> {
        let path = &source.path;
        let stamp = source.stamp;
        if let Some(bytes) = &source.compiled {
            return Ok(Prepared {
                stamp,
                digest: blake3::hash(bytes),
                bytes: Some(bytes.clone()),
            });
        }
        let mut bytes = None;
        let digest = self
            .fingerprints
            .try_get_with(stamp, || {
                let content = read_stable(path, stamp)?;
                let digest = blake3::hash(&content);
                bytes = Some(Bytes::from(content));
                Ok::<_, Failure>(digest)
            })
            .map_err(|failure| *failure)?;
        Ok(Prepared {
            stamp,
            digest,
            bytes,
        })
    }

    /// Moka 同一个键只执行一次生成闭包，失败后仍可重试。
    fn cached(
        &self,
        key: Hash,
        build: impl FnOnce() -> Result<Bytes, Failure>,
    ) -> Result<Bytes, Failure> {
        self.artifacts
            .try_get_with(key, || {
                if self.shared.is_none() {
                    if let Some(bytes) = self.disk.read(&key) {
                        return Ok(bytes);
                    }
                }
                let bytes = build()?;
                if self.shared.is_none() {
                    self.disk.write(&key, &bytes);
                }
                Ok(bytes)
            })
            .map_err(|failure| *failure)
    }

    fn remember(&self, key: Hash, bytes: &Bytes) {
        self.artifacts.insert(key, bytes.clone());
    }

    /// 只查询内存。源摘要或压缩产物缺失时，由服务调度读盘和生成工作。
    pub fn memory_hit(&self, cfg: &Config, selection: &Selection, gzip: bool) -> Option<Bytes> {
        let digests = selection
            .sources
            .iter()
            .map(|source| {
                if source.compiled.is_some() {
                    return None;
                }
                self.fingerprints.get(&source.stamp)
            })
            .collect::<Option<Vec<_>>>()?;
        let key = artifact_key(cfg, selection, digests.into_iter());
        self.artifacts
            .get(&if gzip { gzip_key(cfg, key) } else { key })
    }

    pub fn get(
        &self,
        cfg: &Config,
        selection: &Selection,
        gzip: bool,
        debug: bool,
    ) -> Result<Bytes, Failure> {
        if debug {
            let body = render(cfg, selection, true)?;
            return if gzip {
                encode(&body, cfg.encode_level)
            } else {
                Ok(body.into())
            };
        }
        let mut files: Vec<_> = selection
            .sources
            .iter()
            .map(|source| self.prepare(source))
            .collect::<Result<_, _>>()?;
        let key = artifact_key(cfg, selection, files.iter().map(|file| file.digest));
        if let (Some(shared), Some(shared_key)) = (&self.shared, crate::shared::key(cfg, selection)) {
            if let Some(bytes) = shared.read(&shared_key, gzip) {
                self.remember(if gzip { gzip_key(cfg, key) } else { key }, &bytes);
                return Ok(bytes);
            }
        }
        let mut plain = || {
            self.cached(key, || {
                // 摘要命中但产物被淘汰时才重新读取，避免文件在两次读取间变化导致缓存污染。
                for (source, file) in selection.sources.iter().zip(&mut files) {
                    if file.bytes.is_none() {
                        let bytes = read_stable(&source.path, file.stamp)?;
                        if blake3::hash(&bytes) != file.digest {
                            return Err(Failure::Changed);
                        }
                        file.bytes = Some(bytes.into());
                    }
                }
                let inputs: Vec<_> = selection
                    .sources
                    .iter()
                    .zip(&files)
                    .map(|(source, file)| Input {
                        path: &source.path,
                        content: file.bytes.as_deref().expect("文件已加载"),
                        skip: source.skip,
                    })
                    .collect();
                let result =
                    transform::combine(cfg, selection.kind, &inputs, selection.missing, false)
                        .map_err(|_| Failure::Unsupported)?;
                self.builds.fetch_add(1, Ordering::Relaxed);
                Ok(result.into())
            })
        };

        let result = if gzip {
            self.cached(gzip_key(cfg, key), || encode(&plain()?, cfg.encode_level))
        } else {
            plain()
        };
        if let (Ok(bytes), Some(shared), Some(shared_key)) =
            (&result, &self.shared, crate::shared::key(cfg, selection))
        {
            shared.write(&shared_key, gzip, bytes);
        }
        result
    }
}

fn field(hasher: &mut Hasher, value: &[u8]) {
    hasher
        .update(&(value.len() as u64).to_le_bytes())
        .update(value);
}

fn gzip_key(cfg: &Config, key: Hash) -> Hash {
    Hasher::new()
        .update(b"gzip")
        .update(&[cfg.encode_level as u8])
        .update(key.as_bytes())
        .finalize()
}

fn artifact_key(cfg: &Config, selection: &Selection, digests: impl Iterator<Item = Hash>) -> Hash {
    let mut hash = Hasher::new();
    hash.update(FORMAT).update(&[
        selection.kind as u8,
        selection.missing as u8,
        cfg.concat_only as u8,
        cfg.rewrite_css_uris as u8,
        cfg.bubble_css_imports as u8,
    ]);
    for (source, digest) in selection.sources.iter().zip(digests) {
        field(&mut hash, source.logical.as_bytes());
        if selection.kind == Kind::Css && cfg.rewrite_css_uris {
            let directory = transform::public_directory(&source.path, cfg).unwrap_or_default();
            field(&mut hash, directory.as_bytes());
        }
        hash.update(&[source.skip as u8]).update(digest.as_bytes());
    }
    hash.finalize()
}

pub fn render(cfg: &Config, selection: &Selection, debug: bool) -> Result<Vec<u8>, Failure> {
    let files: Vec<_> = selection
        .sources
        .iter()
        .map(|source| match &source.compiled {
            Some(bytes) => Ok(bytes.clone()),
            None => read_stable(&source.path, stamp(&source.path)?).map(Bytes::from),
        })
        .collect::<Result<_, _>>()?;
    let inputs: Vec<_> = selection
        .sources
        .iter()
        .zip(&files)
        .map(|(source, bytes)| Input {
            path: &source.path,
            content: bytes,
            skip: source.skip,
        })
        .collect();
    transform::combine(cfg, selection.kind, &inputs, selection.missing, debug)
        .map_err(|_| Failure::Unsupported)
}

fn encode(bytes: &[u8], level: u32) -> Result<Bytes, Failure> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(level));
    encoder.write_all(bytes).map_err(|_| Failure::Encoding)?;
    encoder
        .finish()
        .map(Bytes::from)
        .map_err(|_| Failure::Encoding)
}
