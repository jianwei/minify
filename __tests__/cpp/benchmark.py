#!/usr/bin/env python3
"""使用同一组样本对比 PHP、Rust 与 C++ 的阶段和 HTTP 性能。"""

import argparse
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit


RUST_TEST_DIR = Path(__file__).resolve().parents[1] / "rust"
sys.path.insert(0, str(RUST_TEST_DIR))
from benchmark import WARMUPS, WORKLOADS, create_queries, get_sample, print_result


STAGES = ("read", "join", "minify", "gzip", "total")
BYTE_COUNTS = ("input_bytes", "minified_bytes", "gzip_bytes")


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--php", required=True, help="隔离的 PHP URL，以 /min/ 结尾")
    parser.add_argument("--rust", required=True, help="隔离的 Rust URL，以 /min/ 结尾")
    parser.add_argument("--cpp", required=True, help="隔离的 C++ URL，以 /min/ 结尾")
    parser.add_argument("--root", required=True, type=Path, help="三套服务共同使用的文档根")
    parser.add_argument("--files", required=True, type=Path, help="JS 和 CSS 样本目录")
    parser.add_argument("--rounds", type=int, default=100, help="各 HTTP 场景测量轮数")
    parser.add_argument("--stages", action="store_true", help="先运行三套阶段测量，再测 HTTP")
    parser.add_argument("--stage-rounds", type=int, default=200, help="各原生阶段测量轮数")
    parser.add_argument("--rust-stages", default="/tmp/rust-stages", help="Rust 阶段测量程序")
    parser.add_argument("--cpp-stages", default="/tmp/cpp-stages", help="C++ 阶段测量程序")
    parser.add_argument("--output", type=Path, help="写入原始样本与摘要 JSON 文件")
    parser.add_argument("--service-pids", nargs=3, type=int, metavar=("PHP", "RUST", "CPP"),
                        help="同一 Linux PID 命名空间内三个独立服务的进程号，用于统计 CPU 和峰值 RSS")
    args = parser.parse_args()
    endpoints = (args.php, args.rust, args.cpp)
    for endpoint in endpoints:
        url = urlsplit(endpoint)
        if (
            url.scheme not in ("http", "https")
            or not url.hostname
            or not url.path.endswith("/min/")
            or url.query
            or url.fragment
        ):
            parser.error("服务 URL 必须以 /min/ 结尾且不包含查询或片段。")
    if len(set(endpoints)) != len(endpoints):
        parser.error("PHP、Rust 和 C++ 必须使用不同端点。")
    if args.rounds < 1 or args.stage_rounds < 1:
        parser.error("rounds 和 stage-rounds 必须大于 0。")
    args.root = args.root.resolve(strict=True)
    args.files = args.files.resolve(strict=True)
    if not args.root.is_dir() or not args.files.is_dir():
        parser.error("root 和 files 必须是目录。")
    return args


def rotated_endpoints(endpoints, round_number):
    # 逐轮轮换首个服务，并在完整一轮后反向，平衡 3 个先后位置。
    order = endpoints if round_number // len(endpoints) % 2 == 0 else endpoints[::-1]
    step = round_number % len(endpoints)
    return order[step:] + order[:step]


def process_stats(pids):
    snapshots = []
    for pid in pids:
        proc = Path("/proc") / str(pid)
        fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
        high_water = next(line for line in (proc / "status").read_text().splitlines()
                          if line.startswith("VmHWM:"))
        snapshots.append((fields[19], int(fields[11]) + int(fields[12]), int(high_water.split()[1])))
    return snapshots


def resource_summary(endpoints, initial, final, requests):
    usage = {}
    for (engine, _), before, after in zip(endpoints, initial, final):
        if before[0] != after[0]:
            raise RuntimeError(f"{engine} 在测量中重启")
        cpu_ms = 1000 * (after[1] - before[1]) / os.sysconf("SC_CLK_TCK")
        usage[engine] = {"requests": requests, "cpu_ms": cpu_ms, "peak_rss_kib": after[2]}
        print(f"{engine} 共 {requests} 个请求，进程 CPU {cpu_ms:.0f} ms，"
              f"进程启动以来峰值 RSS {after[2] / 1024:.2f} MiB")
    return usage


def percentiles(values):
    ordered = sorted(values)
    return {
        "median": statistics.median(ordered),
        "p95": ordered[math.ceil(len(ordered) * 0.95) - 1],
    }


def native_samples(args):
    commands = (
        ("PHP 4.0.2", ("php", str(RUST_TEST_DIR / "stages.php"))),
        ("Rust", (args.rust_stages,)),
        ("C++", (args.cpp_stages,)),
    )
    raw = {}
    summary = {}
    for engine, command in commands:
        argv = (*command, str(args.files), str(args.stage_rounds))
        result = subprocess.run(argv, capture_output=True, check=True, text=True)
        if result.stderr:
            print(result.stderr, file=sys.stderr, end="")
        groups = json.loads(result.stdout)
        engine_summary = {}
        for kind, *_ in WORKLOADS:
            sample = groups[kind]
            for phase in STAGES:
                values = sample[phase]
                if len(values) != args.stage_rounds or any(
                    not isinstance(value, (int, float)) or not math.isfinite(value) or value < 0
                    for value in values
                ):
                    raise RuntimeError(f"{engine} 的 {kind} {phase} 阶段样本格式错误")
            if any(not isinstance(sample[key], int) or sample[key] <= 0 for key in BYTE_COUNTS):
                raise RuntimeError(f"{engine} 的 {kind} 资源体积无效")
            engine_summary[kind] = {
                **{phase: percentiles(sample[phase]) for phase in STAGES},
                **{key: sample[key] for key in BYTE_COUNTS},
            }
        if raw and any(
            next(iter(raw.values()))[kind]["input_bytes"] != groups[kind]["input_bytes"]
            for kind, *_ in WORKLOADS
        ):
            raise RuntimeError(f"{engine} 与 PHP 基线的输入字节数不同")
        raw[engine] = groups
        summary[engine] = engine_summary
    return {"samples": raw, "summary": summary}


def print_stages(results):
    print("\n原生阶段基准，单位 ms。CSS 的代码压缩包含最终拼接，纯拼接单独计时。")
    print("| 实现 | 资源 | 文件读取 | 纯拼接 | 代码压缩 | gzip 9 | 完整生成 | 完整 P95 | gzip 字节 |")
    print("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
    for engine, groups in results["summary"].items():
        for kind, *_ in WORKLOADS:
            data = groups[kind]
            timing = " | ".join(f"{data[phase]['median']:.6f}" for phase in STAGES)
            print(f"| {engine} | {kind} | {timing} | {data['total']['p95']:.3f} | "
                  f"{data['gzip_bytes']} |")


def http_samples(endpoints, root, kind, mime, fixture, rounds):
    queries = create_queries(root, kind, fixture, rounds)
    cold = {engine: [] for engine, _ in endpoints}
    hot = {engine: [] for engine, _ in endpoints}
    for index in range(rounds + WARMUPS):
        query = queries[f"cold-{index}"]
        for engine, endpoint in rotated_endpoints(endpoints, index):
            sample = get_sample(endpoint, query, mime)
            if index >= WARMUPS:
                cold[engine].append(sample[:2])

    base = queries["hot"]
    expected = {engine: get_sample(endpoint, base, mime)[2] for engine, endpoint in endpoints}
    for index in range(rounds + WARMUPS):
        query = f"{base}&{index + 1}"
        for engine, endpoint in rotated_endpoints(endpoints, index):
            sample = get_sample(endpoint, query, mime, versioned=True)
            if sample[2] != expected[engine]:
                raise RuntimeError(f"{engine} 的 {kind} 仅修改版本号后返回不同正文")
            if index >= WARMUPS:
                hot[engine].append(sample[:2])

    return {
        engine: {"cold": cold[engine], "version_change": hot[engine]}
        for engine, _ in endpoints
    }


def print_and_summarize_http(groups):
    summary = {}
    for kind, engines in groups.items():
        summaries = {}
        for engine, cases in engines.items():
            stage = {}
            for key, scenario in (("cold", "冷生成"), ("version_change", "改版本号热请求")):
                samples = cases[key]
                print_result(engine, kind, scenario, samples)
                timings = percentiles([elapsed for elapsed, _ in samples])
                sizes = [size for _, size in samples]
                stage[key] = {
                    "median_ms": timings["median"],
                    "p95_ms": timings["p95"],
                    "median_gzip_bytes": statistics.median(sizes),
                    "min_gzip_bytes": min(sizes),
                    "max_gzip_bytes": max(sizes),
                }
            summaries[engine] = stage
        summary[kind] = summaries
    return summary


def main():
    args = parse_args()
    endpoints = (("PHP 4.0.2", args.php), ("Rust", args.rust), ("C++", args.cpp))
    conditions = {
        "client_platform": platform.platform(),
        "python": platform.python_version(),
        "http_rounds": args.rounds,
        "http_warmups": WARMUPS,
        "stage_rounds": args.stage_rounds if args.stages else None,
        "endpoints": dict(endpoints),
        "http_sample_fields": ["elapsed_ms", "gzip_bytes"],
    }
    report = {"conditions": conditions}
    if args.stages:
        report["stages"] = native_samples(args)
        print_stages(report["stages"])

    print(f"\nHTTP 测试端 {platform.system()} {platform.machine()}，"
          f"每组 {args.rounds} 次测量和 {WARMUPS} 次预热。")
    print("三服务轮换。每次新建 TCP 连接，请求 gzip，计时到正文完整接收。")
    print("冷请求使用独立源路径和标记注释，热请求预生成后仅修改数字版本号。")
    print("| 实现 | 资源 | 场景 | 样本数 | 中位数 ms | P95 ms | gzip 中位字节 | gzip 字节范围 |")
    print("| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |")
    groups = {}
    if args.service_pids:
        initial = process_stats(args.service_pids)
    with tempfile.TemporaryDirectory(prefix="minify-cpp-benchmark-", dir=args.root) as temp:
        root = Path(temp)
        root.chmod(0o755)
        for kind, names, mime in WORKLOADS:
            fixture = {name: (args.files / name).read_bytes() for name in names}
            groups[kind] = http_samples(endpoints, root, kind, mime, fixture, args.rounds)
    report["http"] = {"samples": groups, "summary": print_and_summarize_http(groups)}
    if args.service_pids:
        count = len(WORKLOADS) * (2 * (args.rounds + WARMUPS) + 1)
        report["resources"] = resource_summary(endpoints, initial, process_stats(args.service_pids), count)
    if args.output:
        args.output.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        print(f"\n原始结果和摘要已写入 {args.output}")


if __name__ == "__main__":
    main()
