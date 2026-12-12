use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::time::{Duration, UNIX_EPOCH};

use blake3::Hash;
use minify_service::disk::Disk;

fn entry(root: &Path, key: &Hash) -> PathBuf {
    root.join("rust-v1").join(format!("{}.cache", key.to_hex()))
}

#[test]
fn disk_cache_survives_reopen_and_returns_original_bytes() {
    let root = tempfile::tempdir().unwrap();
    let key = blake3::hash(b"one");
    let payload = b"abc\0\xff";
    Disk::new(root.path(), 4096).write(&key, payload);
    let disk = Disk::new(root.path(), 4096);
    assert_eq!(&disk.read(&key).unwrap()[..], payload);
}

#[test]
fn checksum_mismatch_and_wrong_cache_key_are_misses() {
    let root = tempfile::tempdir().unwrap();
    let disk = Disk::new(root.path(), 4096);
    let first = blake3::hash(b"one");
    let second = blake3::hash(b"two");
    disk.write(&first, b"abc");
    fs::copy(entry(root.path(), &first), entry(root.path(), &second)).unwrap();
    assert!(disk.read(&second).is_none());
    let path = entry(root.path(), &first);
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(path, bytes).unwrap();
    assert!(disk.read(&first).is_none());
    disk.write(&first, b"healthy");
    assert_eq!(&disk.read(&first).unwrap()[..], b"healthy");
}

#[test]
fn disk_eviction_removes_old_entries_and_preserves_nearby_files() {
    let root = tempfile::tempdir().unwrap();
    let disk = Disk::new(root.path(), 250);
    let namespace = root.path().join("rust-v1");
    let sibling = root.path().join("legacy-php-cache");
    let foreign = namespace.join("foreign");
    fs::write(&sibling, b"php").unwrap();
    fs::write(&foreign, b"foreign").unwrap();
    let old = blake3::hash(b"old");
    let middle = blake3::hash(b"middle");
    let newest = blake3::hash(b"newest");
    let payload = [7; 60];
    disk.write(&old, &payload);
    File::open(entry(root.path(), &old))
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1000))
        .unwrap();
    disk.write(&middle, &payload);
    disk.write(&newest, &payload);
    assert!(disk.read(&old).is_none());
    assert_eq!(&disk.read(&middle).unwrap()[..], &payload);
    assert_eq!(&disk.read(&newest).unwrap()[..], &payload);
    assert_eq!(fs::read(&sibling).unwrap(), b"php");
    assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
}

#[test]
fn disk_disabling_or_rejecting_large_entries_avoids_creation() {
    let root = tempfile::tempdir().unwrap();
    let key = blake3::hash(b"too big");
    let disabled = Disk::new(root.path(), 0);
    disabled.write(&key, b"test");
    assert!(disabled.read(&key).is_none());
    assert!(!root.path().join("rust-v1").exists());
    let small = Disk::new(root.path(), 128);
    small.write(&key, &[0; 128]);
    assert!(!entry(root.path(), &key).exists());
}

#[test]
fn existing_symbolic_link_cannot_redirect_namespace() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), root.path().join("rust-v1")).unwrap();
    let disk = Disk::new(root.path(), 4096);
    let key = blake3::hash(b"draw");
    disk.write(&key, b"side effect");
    assert!(disk.read(&key).is_none());
    assert_eq!(outside.path().read_dir().unwrap().count(), 0);
}

#[test]
fn restart_reaps_abandoned_temporary_file_and_recovers_corrupt_quota() {
    let root = tempfile::tempdir().unwrap();
    let first = blake3::hash(b"first");
    Disk::new(root.path(), 1024).write(&first, b"cache value");
    let namespace = root.path().join("rust-v1");
    let abandoned = namespace.join(".part-123abc456DEF");
    fs::write(&abandoned, b"partial data").unwrap();
    fs::write(namespace.join(".quota"), b"partial tally").unwrap();
    let disk = Disk::new(root.path(), 1024);
    assert!(!abandoned.exists());
    assert_eq!(&disk.read(&first).unwrap()[..], b"cache value");
    let second = blake3::hash(b"second");
    disk.write(&second, b"more cache data");
    assert_eq!(&disk.read(&second).unwrap()[..], b"more cache data");
}

#[test]
fn concurrent_writes_publish_complete_entries_within_shared_capacity() {
    let root = tempfile::tempdir().unwrap();
    let max = 1024;
    let mut own_disks = Vec::new();
    let barrier = Arc::new(Barrier::new(9));
    for index in 0u8..8 {
        let disk = Disk::new(root.path(), max);
        let barrier = Arc::clone(&barrier);
        own_disks.push(std::thread::spawn(move || {
            barrier.wait();
            let key = blake3::hash(&[index]);
            let payload = [index; 200];
            disk.write(&key, &payload);
            if let Some(bytes) = disk.read(&key) {
                assert_eq!(&bytes[..], &payload);
            }
        }));
    }
    barrier.wait();
    for thread in own_disks {
        thread.join().unwrap();
    }
    let lengths: Vec<u64> = root
        .path()
        .join("rust-v1")
        .read_dir()
        .unwrap()
        .map(Result::unwrap)
        .filter(|item| item.path().extension().is_some_and(|ext| ext == "cache"))
        .map(|item| item.metadata().unwrap().len())
        .collect();
    assert!(!lengths.is_empty());
    assert!(lengths.into_iter().sum::<u64>() <= max);
}
