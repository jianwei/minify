#!/usr/bin/env python3
"""对同一批文件执行 PHP 与 Rust 的阶段基准，对比中位数和 P95，单位为毫秒。"""

import argparse
import json
import math
from pathlib import Path
from statistics import median
import subprocess


STEPS = {"read": "读取", "join": "纯拼接", "minify": "代码压缩", "gzip": "gzip 9", "total": "完整生成"}


def run(command, directory):
    result = subprocess.run(command, cwd=directory, capture_output=True, text=True)
    if result.returncode:
        raise SystemExit(result.stderr or result.stdout)
    return json.loads(result.stdout)


def p95(samples):
    return sorted(samples)[math.ceil(len(samples) * 0.95) - 1]


def report(php, rust, rounds):
    print(f"每组预热 10 次，正式测量 {rounds} 次。单位为毫秒。")
    for kind in ("JS", "CSS"):
        left, right = php[kind], rust[kind]
        assert left["input_bytes"] == right["input_bytes"] > 0
        print(f'\n{kind} 输入 {left["input_bytes"]} 字节。')
        for name, data in (("PHP", left), ("Rust", right)):
            print(f'{name} 压缩后 {data["minified_bytes"]} 字节，gzip 后 {data["gzip_bytes"]} 字节。')
        print("| 阶段 | PHP 中位 | Rust 中位 | PHP P95 | Rust P95 | 中位耗时比 PHP/Rust |")
        print("| --- | ---: | ---: | ---: | ---: | ---: |")
        for key, label in STEPS.items():
            a, b = left[key], right[key]
            assert len(a) == len(b) == rounds
            assert min(a) >= 0 and min(b) >= 0 and median(b) > 0
            print(f"| {label} | {median(a):.6f} | {median(b):.6f} | "
                  f"{p95(a):.6f} | {p95(b):.6f} | {median(a) / median(b):.2f} |")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("files", type=Path, help="样本目录，含 js0.js 至 js2.js 和 css0.css、css1.css")
    parser.add_argument("--rounds", type=int, default=200)
    parser.add_argument("--output", type=Path, help="可选的原始 JSON 输出路径")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("轮数必须大于零")
    here = Path(__file__).resolve().parent
    crate = here.parents[1] / "rust"
    options = [str(args.files.resolve(strict=True)), str(args.rounds)]
    php = run(["php", str(here / "stages.php"), *options], crate)
    rust = run(["cargo", "bench", "--locked", "--bench", "stages", "--", *options], crate)
    report(php, rust, args.rounds)
    if args.output:
        args.output.write_text(json.dumps({"php": php, "rust": rust}), encoding="utf-8")


if __name__ == "__main__":
    main()
