#!/usr/bin/env python3
"""在同一文档根下测 PHP 4.0.2 与 Rust 的 HTTP 冷生成和热缓存性能。"""

import argparse
import gzip
import hashlib
import math
from pathlib import Path
import platform
import statistics
import tempfile
import time
from urllib.parse import quote, urlsplit

from http_compare import fetch


WORKLOADS = (
    ("JS", ("js0.js", "js1.js", "js2.js"), "application/x-javascript"),
    ("CSS", ("css0.css", "css1.css"), "text/css"),
)
HTTP_HEADERS = {"Accept-Encoding": "gzip"}
WARMUPS = 2


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--php", required=True, help="隔离的 PHP 端点，以 /min/ 结尾")
    parser.add_argument("--rust", required=True, help="隔离的 Rust 端点，以 /min/ 结尾")
    parser.add_argument("--root", required=True, type=Path, help="两服务共同使用的文档根")
    parser.add_argument("--files", required=True, type=Path, help="五个 JS/CSS 样本文件所在目录")
    parser.add_argument("--rounds", type=int, default=30, help="各场景的测量轮数，默认 30")
    args = parser.parse_args()
    for endpoint in (args.php, args.rust):
        url = urlsplit(endpoint)
        if url.scheme not in ("http", "https") or not url.hostname or not url.path.endswith("/min/") \
                or url.query or url.fragment:
            parser.error("两个服务 URL 必须以 /min/ 结尾且不包含查询或片段。")
    if args.php == args.rust:
        parser.error("PHP 与 Rust 必须使用不同端点。")
    if args.rounds < 1:
        parser.error("rounds 必须大于 0。")
    args.root = args.root.resolve(strict=True)
    if not args.root.is_dir() or not args.files.is_dir():
        parser.error("root 和 files 必须是目录。")
    return args


def create_queries(root, kind, fixture, rounds):
    names = tuple(fixture)
    targets = {}
    for label in ["hot", *(f"cold-{index}" for index in range(rounds + WARMUPS))]:
        folder = root / f"{kind.lower()}-{label}"
        folder.mkdir(mode=0o755)
        for name, data in fixture.items():
            if name == names[-1] and label != "hot":
                # 同一引擎的冷样本具有不同路径与源字节，避免内容指纹命中上一轮。
                data += f"\n/* {root.name}/{folder.name} */\n".encode("ascii")
            (folder / name).write_bytes(data)
        relative = f"{root.name}/{folder.name}"
        targets[label] = f"?b={quote(relative)}&f={','.join(names)}"
    return targets


def get_sample(endpoint, query, mime, versioned=False):
    start = time.perf_counter_ns()
    status, headers, compressed = fetch(endpoint, query, HTTP_HEADERS)
    elapsed_ms = (time.perf_counter_ns() - start) / 1_000_000
    if status != 200:
        raise RuntimeError(f"{endpoint}{query} 返回 {status}，预期 200")
    if headers.get("content-type", "").split(";", 1)[0] != mime:
        raise RuntimeError(f"{endpoint}{query} 返回非预期 MIME 类型")
    if headers.get("content-encoding") != "gzip":
        raise RuntimeError(f"{endpoint}{query} 缺少 gzip 响应头")
    if "content-length" in headers and int(headers["content-length"]) != len(compressed):
        raise RuntimeError(f"{endpoint}{query} 返回的 gzip 正文长度与响应头不符")
    if versioned and "max-age=31536000" not in headers.get("cache-control", "").split(", "):
        raise RuntimeError(f"{endpoint}{query} 未采用版本 URL 的一年缓存规则")
    content = gzip.decompress(compressed)
    if not content or b"Minify: at least one missing file" in content:
        raise RuntimeError(f"{endpoint}{query} 未生成完整产物")
    return elapsed_ms, len(compressed), hashlib.sha256(content).digest()


def print_result(implementation, kind, scenario, samples):
    timings = sorted(row[0] for row in samples)
    sizes = sorted(row[1] for row in samples)
    percentile95 = timings[math.ceil(len(timings) * 0.95) - 1]
    print(f"| {implementation} | {kind} | {scenario} | {len(samples)} | "
          f"{statistics.median(timings):.3f} | {percentile95:.3f} | "
          f"{int(statistics.median(sizes))} | {sizes[0]}–{sizes[-1]} |")


def benchmark(endpoints, root, kind, mime, fixture, rounds):
    queries = create_queries(root, kind, fixture, rounds)
    cold = {engine: [] for engine, _ in endpoints}
    warm = {engine: [] for engine, _ in endpoints}
    for index in range(rounds + WARMUPS):
        query = queries[f"cold-{index}"]
        # 交替请求顺序，避免每一轮都让同一个后端先读取源文件。
        engines = endpoints if index % 2 == 0 else endpoints[::-1]
        for engine, endpoint in engines:
            sample = get_sample(endpoint, query, mime)
            if index >= WARMUPS:
                cold[engine].append(sample)

    base = queries["hot"]
    # 使用固定 URL 生成产物，再换查询版本号。只验证同一引擎失效前后的产物。
    expected = {
        engine: get_sample(endpoint, base, mime)[2]
        for engine, endpoint in endpoints
    }
    for index in range(rounds + WARMUPS):
        versioned = f"{base}&{index + 1}"
        engines = endpoints if index % 2 == 0 else endpoints[::-1]
        for engine, endpoint in engines:
            sample = get_sample(endpoint, versioned, mime, versioned=True)
            if sample[2] != expected[engine]:
                raise RuntimeError(f"{endpoint}{versioned} 在仅修改版本号时返回了不同正文")
            if index >= WARMUPS:
                warm[engine].append(sample)

    for engine, _ in endpoints:
        print_result(engine, kind, "冷生成", cold[engine])
        print_result(engine, kind, "改版本号热请求", warm[engine])


def main():
    args = parse_args()
    endpoints = (("PHP 4.0.2", args.php), ("Rust", args.rust))
    workloads = [
        (kind, mime, {name: (args.files / name).read_bytes() for name in names})
        for kind, names, mime in WORKLOADS
    ]
    print(f"测试端 {platform.system()} {platform.machine()}，Python {platform.python_version()}。")
    print(f"PHP {args.php}，Rust {args.rust}，每组 {args.rounds} 次测量和 {WARMUPS} 次预热。")
    for kind, _, files in workloads:
        print(f"{kind} 样本 {len(files)} 个文件，原始大小 {sum(map(len, files.values()))} 字节。")
    print("顺序请求，交替切换服务。每次新建连接，延迟包括 HTTP 传输到完整正文接收。")
    print("使用 gzip。冷请求每轮使用独立目录和轻量标记注释，热请求仅修改数字版本号。")
    print("不清理共享缓存或操作系统页缓存。热请求校验正文一致，不通过耗时判断内部缓存是否命中。")
    print("| 实现 | 资源 | 场景 | 样本数 | 中位数 ms | P95 ms | gzip 中位字节 | gzip 字节范围 |")
    print("| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |")
    with tempfile.TemporaryDirectory(prefix="minify-benchmark-", dir=args.root) as temp:
        root = Path(temp)
        root.chmod(0o755)
        for kind, mime, files in workloads:
            benchmark(endpoints, root, kind, mime, files, args.rounds)


if __name__ == "__main__":
    main()
