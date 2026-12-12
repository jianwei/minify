use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use axum::body::Bytes;
use blake3::{Hash, Hasher};

const NAMESPACE: &str = "rust-v1";
const LOCK_FILE: &str = ".quota";
const PART_PREFIX: &str = ".part-";
const PART_RANDOM: usize = 12;
const FILE_MAGIC: &[u8; 8] = b"MINIFY\x01\0";
const DIGEST_LEN: usize = 32;
const HEADER_LEN: usize = FILE_MAGIC.len() + DIGEST_LEN;
const TALLY_LEN: usize = 8 + DIGEST_LEN;

pub struct Disk {
    namespace: Option<PathBuf>,
    max_bytes: u64,
}

impl Disk {
    pub fn new(dir: &Path, max_bytes: u64) -> Self {
        let namespace = (max_bytes > 0).then(|| dir.join(NAMESPACE));
        let mut disk = Self {
            namespace,
            max_bytes,
        };
        if disk.initialize().is_err() {
            disk.namespace = None;
        }
        disk
    }

    pub fn read(&self, key: &Hash) -> Option<Bytes> {
        self.read_entry(key).ok().flatten()
    }

    pub fn write(&self, key: &Hash, bytes: &[u8]) {
        let _ = self.write_entry(key, bytes);
    }

    fn initialize(&self) -> io::Result<()> {
        let Some(dir) = &self.namespace else {
            return Ok(());
        };
        fs::create_dir_all(dir.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let mut lock = lock_namespace(dir)?;
        let size = trim_namespace(dir, self.max_bytes)?;
        write_tally(&mut lock, size)
    }

    fn read_entry(&self, key: &Hash) -> io::Result<Option<Bytes>> {
        let Some(dir) = &self.namespace else {
            return Ok(None);
        };
        check_directory(dir)?;
        let path = dir.join(entry_name(key));
        let mut file = open_regular(&path, &OpenOptions::new().read(true))?;
        let size = file.metadata()?.len();
        let Some(payload_size) = size
            .checked_sub(HEADER_LEN as u64)
            .filter(|_| size <= self.max_bytes)
            .and_then(|len| usize::try_from(len).ok())
        else {
            return Ok(None);
        };
        let mut header = [0; HEADER_LEN];
        file.read_exact(&mut header)?;
        if &header[..FILE_MAGIC.len()] != FILE_MAGIC {
            return Ok(None);
        }
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(payload_size)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        file.take(size - HEADER_LEN as u64)
            .read_to_end(&mut payload)?;
        let expected = entry_digest(key, &payload);
        if payload.len() != payload_size || header[FILE_MAGIC.len()..] != expected.as_bytes()[..] {
            return Ok(None);
        }
        Ok(Some(Bytes::from(payload)))
    }

    fn write_entry(&self, key: &Hash, payload: &[u8]) -> io::Result<()> {
        let Some(dir) = &self.namespace else {
            return Ok(());
        };
        let size = (payload.len() as u64).saturating_add(HEADER_LEN as u64);
        if size > self.max_bytes {
            return Ok(());
        }
        let digest = entry_digest(key, payload);
        let mut lock = lock_namespace(dir)?;
        let target = dir.join(entry_name(key));
        let current = match read_tally(&mut lock) {
            Some(current) if current <= self.max_bytes - size => current,
            // 按产物生成时间清理。批量腾出部分空间，避免容量用满后每次写入都遍历目录。
            _ => trim_namespace(
                dir,
                (self.max_bytes - size).saturating_sub(self.max_bytes / 8),
            )?,
        };
        // 先预留临时文件空间。进程中断最多会多计，下一次清理会重新测量。
        write_tally(&mut lock, current + size)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(PART_PREFIX)
            .rand_bytes(PART_RANDOM)
            .tempfile_in(dir)?;
        temporary.write_all(FILE_MAGIC)?;
        temporary.write_all(digest.as_bytes())?;
        temporary.write_all(payload)?;
        // 文件损坏或突然断电时，读取校验将该条目视为未命中。
        let replaced = regular_file(&target).map_or(0, |metadata| metadata.len());
        temporary.persist(target)?;
        write_tally(&mut lock, (current + size).saturating_sub(replaced))
    }
}

fn entry_name(key: &Hash) -> String {
    format!("{}.cache", key.to_hex())
}

fn entry_digest(key: &Hash, payload: &[u8]) -> Hash {
    Hasher::new()
        .update(key.as_bytes())
        .update(payload)
        .finalize()
}

fn check_directory(dir: &Path) -> io::Result<()> {
    if fs::symlink_metadata(dir)?.file_type().is_dir() {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

fn regular_file(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_file() && metadata.nlink() == 1 {
        Ok(metadata)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

fn open_regular(path: &Path, options: &OpenOptions) -> io::Result<File> {
    let expected = regular_file(path)?;
    let file = options.open(path)?;
    let actual = file.metadata()?;
    if expected.dev() == actual.dev() && expected.ino() == actual.ino() {
        Ok(file)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

fn lock_namespace(dir: &Path) -> io::Result<File> {
    check_directory(dir)?;
    let path = dir.join(LOCK_FILE);
    let mut options = OpenOptions::new();
    options.read(true).write(true).mode(0o600);
    let file = match options.clone().create_new(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            open_regular(&path, &options)?
        }
        Err(error) => return Err(error),
    };
    file.lock()?;
    Ok(file)
}

fn read_tally(file: &mut File) -> Option<u64> {
    let mut record = [0; TALLY_LEN];
    file.rewind().ok()?;
    file.read_exact(&mut record).ok()?;
    let (count, digest) = record.split_at(8);
    if blake3::hash(count).as_bytes() == digest {
        Some(u64::from_le_bytes(count.try_into().ok()?))
    } else {
        None
    }
}

fn write_tally(file: &mut File, bytes: u64) -> io::Result<()> {
    let count = bytes.to_le_bytes();
    let mut record = [0; TALLY_LEN];
    record[..8].copy_from_slice(&count);
    record[8..].copy_from_slice(blake3::hash(&count).as_bytes());
    file.rewind()?;
    file.write_all(&record)
}

fn trim_namespace(dir: &Path, max_bytes: u64) -> io::Result<u64> {
    let mut total = 0u64;
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.strip_prefix(PART_PREFIX).is_some_and(|suffix| {
            suffix.len() == PART_RANDOM && suffix.bytes().all(|char| char.is_ascii_alphanumeric())
        }) {
            fs::remove_file(path)?;
        } else if name
            .strip_suffix(".cache")
            .is_some_and(|hex| Hash::from_hex(hex).is_ok())
        {
            let metadata = entry.metadata()?;
            total = total.saturating_add(metadata.len());
            entries.push((
                metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                path,
                metadata.len(),
            ));
        }
    }
    if total > max_bytes {
        entries.sort_unstable();
        for (_, path, len) in entries {
            fs::remove_file(path)?;
            total = total.saturating_sub(len);
            if total <= max_bytes {
                break;
            }
        }
    }
    Ok(total)
}
