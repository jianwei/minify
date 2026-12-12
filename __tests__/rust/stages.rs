//! 与同目录的 stages.php 配对。独立测量各阶段，完整生成单独计时。
use flate2::{write::GzEncoder, Compression};
use minify_service::{
    transform::{self, Input},
    Config, Kind,
};
use serde_json::{json, Value};
use std::{
    env, fs,
    hint::black_box,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

const WARMUP: usize = 10;

fn measure<T>(runs: usize, mut task: impl FnMut() -> T) -> Vec<f64> {
    for _ in 0..WARMUP {
        black_box(task());
    }
    (0..runs)
        .map(|_| {
            let start = Instant::now();
            let result = black_box(task());
            let elapsed = start.elapsed().as_secs_f64() * 1000.;
            drop(result);
            elapsed
        })
        .collect()
}

fn read(paths: &[PathBuf]) -> Vec<Vec<u8>> {
    paths
        .iter()
        .map(|file| fs::read(file).expect("读取样本"))
        .collect()
}

fn transform_files(cfg: &Config, kind: Kind, paths: &[PathBuf], files: &[Vec<u8>]) -> Vec<u8> {
    let inputs: Vec<_> = paths
        .iter()
        .zip(files)
        .map(|(path, content)| Input {
            path,
            content,
            skip: false,
        })
        .collect();
    transform::combine(cfg, kind, &inputs, false, false).expect("转换样本")
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut writer = GzEncoder::new(Vec::new(), Compression::new(9));
    writer.write_all(bytes).unwrap();
    writer.finish().unwrap()
}

fn stages(directory: &Path, kind: Kind, names: &[&str], runs: usize) -> Value {
    let cfg = Config {
        doc_root: directory.parent().unwrap().to_path_buf(),
        ..Config::default()
    };
    let paths: Vec<_> = names.iter().map(|name| directory.join(name)).collect();
    let files = read(&paths);
    let separator = if kind == Kind::Js {
        b"\n;".as_slice()
    } else {
        b""
    };
    let joined = files.join(separator);
    let minify = || match kind {
        Kind::Js => transform_files(&cfg, kind, &paths[..1], std::slice::from_ref(&joined)),
        Kind::Css => transform_files(&cfg, kind, &paths, &files),
    };
    let minified = minify();
    assert_eq!(minified, transform_files(&cfg, kind, &paths, &files));
    let total = || gzip(&transform_files(&cfg, kind, &paths, &read(&paths)));
    assert_eq!(total(), gzip(&minified));
    json!({
        "input_bytes": files.iter().map(Vec::len).sum::<usize>(),
        "minified_bytes": minified.len(),
        "gzip_bytes": gzip(&minified).len(),
        "read": measure(runs, || read(&paths)),
        "join": measure(runs, || files.join(separator)),
        "minify": measure(runs, minify),
        "gzip": measure(runs, || gzip(&minified)),
        "total": measure(runs, total),
    })
}

fn main() {
    let mut args = env::args().skip(1).filter(|value| !value.starts_with("--"));
    let directory = fs::canonicalize(args.next().expect("需要样本目录")).expect("样本目录不存在");
    let runs = args.next().expect("需要测量次数").parse::<usize>().unwrap();
    assert!(runs > 0);
    println!(
        "{}",
        json!({
            "JS": stages(&directory, Kind::Js, &["js0.js","js1.js","js2.js"], runs),
            "CSS": stages(&directory, Kind::Css, &["css0.css","css1.css"], runs)
        })
    );
}
