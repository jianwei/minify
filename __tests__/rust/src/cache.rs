//! 发布和并发缓存回归。每项使用独立的文档根、磁盘目录，TempDir 在离开作用域时清理。
use flate2::read::GzDecoder;
use minify_service::{
    cache::{ArtifactCache, Failure},
    resolver::resolve,
    Config,
};
use std::{fs, io::Read, os::unix::fs::symlink, sync::Barrier, thread};
use tempfile::{tempdir, TempDir};

fn fixture() -> (TempDir, Config) {
    let site = tempdir().unwrap();
    let mut cfg = Config {
        doc_root: fs::canonicalize(site.path()).unwrap(),
        cache_dir: site.path().join("cache"),
        ..Config::default()
    };
    cfg.validate().unwrap();
    fs::write(site.path().join("a.js"), "var a = 11;").unwrap();
    fs::write(site.path().join("b.js"), "var b = 22;").unwrap();
    (site, cfg)
}

fn request(cache: &ArtifactCache, cfg: &Config, query: &str) -> String {
    let snapshot = cfg.snapshot().unwrap();
    let selection = resolve(&snapshot, query).unwrap();
    let body = cache.get(&snapshot, &selection, false, false).unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

#[test]
fn refresh_versions_and_republish_identical_bytes_do_not_regenerate() {
    let (site, cfg) = fixture();
    let cache = ArtifactCache::new(&cfg);
    let body = request(&cache, &cfg, "f=a.js,b.js&123");
    assert!(body.contains("11") && body.contains("22"));
    let new = site.path().join("new.js");
    fs::copy(site.path().join("a.js"), &new).unwrap();
    fs::rename(new, site.path().join("a.js")).unwrap();
    for query in ["f=a.js,b.js&456", "f=a.js,b.js&v=release", "f=a.js,b.js"] {
        assert_eq!(request(&cache, &cfg, query), body);
    }
    assert_eq!(cache.build_count(), 1);
    let restarted = ArtifactCache::new(&cfg);
    assert_eq!(request(&restarted, &cfg, "f=a.js,b.js&999"), body);
    assert_eq!(restarted.build_count(), 0);
}

#[test]
fn same_length_replacement_preserving_mtime_cannot_reuse_old_bytes() {
    let (site, cfg) = fixture();
    let cache = ArtifactCache::new(&cfg);
    assert!(request(&cache, &cfg, "f=a.js").contains("11"));
    let file = site.path().join("a.js");
    let original_time = fs::metadata(&file).unwrap().modified().unwrap();
    let new = site.path().join("new.js");
    fs::write(&new, "var a = 99;").unwrap();
    fs::File::open(&new)
        .unwrap()
        .set_modified(original_time)
        .unwrap();
    fs::rename(new, &file).unwrap();
    let changed = resolve(&cfg, "f=a.js").unwrap();
    assert!(cache.memory_hit(&cfg, &changed, false).is_none());
    assert!(request(&cache, &cfg, "f=a.js").contains("99"));
    assert!(cache
        .memory_hit(&cfg, &changed, false)
        .unwrap()
        .ends_with(b"99;"));
    assert_eq!(cache.build_count(), 2);
}

#[test]
fn switching_release_symlink_reuses_identical_css_and_detects_update() {
    let (site, mut cfg) = fixture();
    let root = site.path();
    for release in ["one", "two"] {
        fs::create_dir(root.join(release)).unwrap();
        fs::write(
            root.join(release).join("main.css"),
            "a { background: url(pic.png) }",
        )
        .unwrap();
    }
    cfg.doc_root = root.join("current");
    symlink(root.join("one"), &cfg.doc_root).unwrap();
    cfg.validate().unwrap();
    let cache = ArtifactCache::new(&cfg);
    let first = request(&cache, &cfg, "f=main.css");
    assert!(first.contains("/pic.png"));
    symlink(root.join("two"), root.join("next")).unwrap();
    fs::rename(root.join("next"), &cfg.doc_root).unwrap();
    assert_eq!(request(&cache, &cfg, "f=main.css"), first);
    assert_eq!(cache.build_count(), 1);
    fs::write(root.join("two/main.css"), "b { color: red; }").unwrap();
    assert!(request(&cache, &cfg, "f=main.css").contains("red"));
}

#[test]
fn file_order_missing_warning_concat_and_debug_are_distinct() {
    let (_site, mut cfg) = fixture();
    let cache = ArtifactCache::new(&cfg);
    let first = request(&cache, &cfg, "f=a.js,b.js");
    let reversed = request(&cache, &cfg, "f=b.js,a.js");
    assert!(first.find("11").unwrap() < first.find("22").unwrap());
    assert!(reversed.find("22").unwrap() < reversed.find("11").unwrap());
    let warning = request(&cache, &cfg, "f=a.js,b.js,missing.js");
    assert!(warning.contains("missing file") && !first.contains("missing file"));
    let selection = resolve(&cfg, "f=a.js,b.js").unwrap();
    let debug = cache.get(&cfg, &selection, false, true).unwrap();
    assert!(std::str::from_utf8(&debug).unwrap().contains("a.js"));
    assert_eq!(cache.build_count(), 3);
    cfg.concat_only = true;
    assert!(request(&cache, &cfg, "f=a.js,b.js").contains("var a = 11;"));
    assert_eq!(cache.build_count(), 4);
}

#[test]
fn concurrent_cold_gzip_and_plain_requests_generate_only_once() {
    let (_site, cfg) = fixture();
    let cache = ArtifactCache::new(&cfg);
    let gate = Barrier::new(12);
    let selection = resolve(&cfg, "f=a.js,b.js").unwrap();
    thread::scope(|scope| {
        let mut tasks = Vec::new();
        for i in 0..12 {
            let gzip = i % 2 == 0;
            let (cache, cfg, selection, gate) = (&cache, &cfg, &selection, &gate);
            tasks.push(scope.spawn(move || {
                gate.wait();
                let body = cache.get(cfg, selection, gzip, false).unwrap();
                if gzip {
                    let mut plain = Vec::new();
                    GzDecoder::new(body.as_ref())
                        .read_to_end(&mut plain)
                        .unwrap();
                    plain
                } else {
                    body.to_vec()
                }
            }));
        }
        let responses: Vec<_> = tasks.into_iter().map(|task| task.join().unwrap()).collect();
        assert!(responses.windows(2).all(|pair| pair[0] == pair[1]));
        assert!(std::str::from_utf8(&responses[0]).unwrap().contains("11"));
    });
    assert_eq!(cache.build_count(), 1);
}

#[test]
fn failed_transform_is_retryable_and_bad_disk_does_not_block_output() {
    let (site, cfg) = fixture();
    fs::write(&cfg.cache_dir, "invalid directory").unwrap();
    let cache = ArtifactCache::new(&cfg);
    fs::write(site.path().join("a.js"), "function (").unwrap();
    let selection = resolve(&cfg, "f=a.js").unwrap();
    assert_eq!(
        cache.get(&cfg, &selection, false, false),
        Err(Failure::Unsupported)
    );
    assert_eq!(cache.build_count(), 0);
    fs::write(site.path().join("a.js"), "var x = 33;").unwrap();
    assert!(request(&cache, &cfg, "f=a.js").contains("33"));
    assert_eq!(cache.build_count(), 1);
}
