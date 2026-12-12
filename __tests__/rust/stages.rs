//! 与同目录的 stages.php 配对。两侧均按读取、处理和 gzip 的顺序计时，CSS 纯拼接另外测量。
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
    let expected = transform_files(&cfg, kind, &paths, &files);
    let compressed = gzip(&expected);
    let mut samples: [Vec<f64>; 5] = std::array::from_fn(|_| Vec::with_capacity(runs));
    for i in 0..(WARMUP + runs) {
        let start = Instant::now();
        let parts = read(&paths);
        let after_read = Instant::now();
        let joined = (kind == Kind::Js).then(|| parts.join(separator));
        let before_minify = Instant::now();
        let minified = match &joined {
            Some(text) => transform_files(&cfg, kind, &paths[..1], std::slice::from_ref(text)),
            None => transform_files(&cfg, kind, &paths, &parts),
        };
        let after_minify = Instant::now();
        let encoded = gzip(&minified);
        let finished = Instant::now();
        let join = if kind == Kind::Js {
            before_minify - after_read
        } else {
            let begin = Instant::now();
            let raw = black_box(parts.join(separator));
            let elapsed = begin.elapsed();
            drop(raw);
            elapsed
        };
        assert_eq!(minified, expected);
        assert_eq!(encoded, compressed);
        if i >= WARMUP {
            let durations = [
                after_read - start,
                join,
                after_minify - before_minify,
                finished - after_minify,
                finished - start,
            ];
            for (samples, duration) in samples.iter_mut().zip(durations) {
                samples.push(duration.as_secs_f64() * 1000.);
            }
        }
    }
    let [read, join, minify, gzip, total] = samples;
    json!({
        "input_bytes": files.iter().map(Vec::len).sum::<usize>(),
        "minified_bytes": expected.len(),
        "gzip_bytes": compressed.len(),
        "read": read, "join": join, "minify": minify, "gzip": gzip, "total": total,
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
