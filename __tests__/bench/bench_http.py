#!/usr/bin/env python3
"""对 PHP、Rust、C++ 三个 Minify 服务执行 HTTP 端到端性能测试。

每轮生成新的资源目录以触发冷生成，再测缓存命中与仅改版本号；
另测 32 路并发、产物字节数和容器 cgroup 的 CPU 与峰值内存。
"""

import argparse
import concurrent.futures
import gzip
import http.client
import json
import math
import platform
import shutil
import statistics
import subprocess
import sys
import time
import uuid
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Optional
from urllib.parse import urlsplit

TIMEOUT_SECONDS = 30


@dataclass(frozen=True)
class Service:
    name: str
    url: str
    container: Optional[str]


def js_source(index):
    lines = [f"// benchmark js {index}", f"function root{index}(a, b) {{ return a + b; }}"]
    for rule in range(600):
        if rule % 80 == 0:
            lines.append(f"// section {rule}")
        lines.append(
            f"function fn{index}_{rule}(x, y) {{ var v = x * {rule} + y;"
            f" if (v > 10) {{ v = v - 1; }} return v; }}"
        )
    return "\n".join(lines) + "\n"


def css_source(index):
    rules = []
    for rule in range(240):
        rules.append(
            f".c{index}-{rule} {{ margin: {rule % 20}px; color: #123456;"
            " background-image: url('../img/dot.svg'); }"
        )
    return "\n".join(rules) + "\n"


def request(origin, path, timeout=TIMEOUT_SECONDS):
    url = urlsplit(origin)
    connection = http.client.HTTPConnection(url.hostname, url.port or 80, timeout=timeout)
    started = time.perf_counter()
    try:
        connection.request("GET", path, headers={"Accept-Encoding": "gzip"})
        response = connection.getresponse()
        body = response.read()
        elapsed = (time.perf_counter() - started) * 1000
        encoding = response.getheader("Content-Encoding", "")
        decoded = gzip.decompress(body) if "gzip" in encoding else body
        return {
            "status": response.status,
            "elapsed_ms": elapsed,
            "encoded": len(body),
            "decoded": len(decoded),
            "body": decoded,
        }
    finally:
        connection.close()


def percentile(samples, fraction):
    ordered = sorted(samples)
    index = max(0, min(len(ordered) - 1, math.ceil(fraction * len(ordered)) - 1))
    return ordered[index]


def summarize(samples):
    return {
        "median_ms": round(statistics.median(samples), 3),
        "p95_ms": round(percentile(samples, 0.95), 3),
        "min_ms": round(min(samples), 3),
        "max_ms": round(max(samples), 3),
        "samples": len(samples),
    }


def prepare_round(site, run_dir, round_index):
    directory = site / run_dir / f"r{round_index:03d}"
    (directory / "img").mkdir(parents=True, exist_ok=True)
    (directory / "img" / "dot.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>\n', encoding="ascii"
    )
    for index in range(3):
        (directory / f"js{index}.js").write_text(js_source(index), encoding="utf-8")
    for index in range(2):
        (directory / f"css{index}.css").write_text(css_source(index), encoding="utf-8")
    return f"{run_dir}/r{round_index:03d}"


def cgroup_snapshot(container):
    if not container:
        return None
    try:
        cpu = subprocess.run(
            ["docker", "exec", container, "cat", "/sys/fs/cgroup/cpu.stat"],
            capture_output=True, text=True, timeout=20, check=True
        ).stdout
        peak = subprocess.run(
            ["docker", "exec", container, "cat", "/sys/fs/cgroup/memory.peak"],
            capture_output=True, text=True, timeout=20, check=True
        ).stdout.strip()
        usage = next(int(line.split()[1]) for line in cpu.splitlines() if line.startswith("usage_usec "))
        return {"cpu_us": usage, "peak_bytes": int(peak)}
    except (subprocess.SubprocessError, OSError, StopIteration, ValueError) as error:
        print(f"警告：无法读取 {container} 的 cgroup 指标：{error}", file=sys.stderr)
        return None


def measure_round(service, path):
    cold = request(service.url, path)
    warm = request(service.url, path)
    version = request(service.url, path.rsplit("&", 1)[0] + "&1000000")
    return cold, warm, version


def measure_concurrency(service, path, workers):
    def one(index):
        return request(service.url, f"{path}&{900000 + index}")

    begin = time.perf_counter()
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        responses = list(pool.map(one, range(workers)))
    elapsed = (time.perf_counter() - begin) * 1000
    return {
        "requests": workers,
        "total_ms": round(elapsed, 3),
        "per_request_ms": round(elapsed / workers, 3),
        "success": sum(1 for response in responses if response["status"] == 200),
        "unique_bodies": len({response["body"] for response in responses}),
    }


def collect_samples(kind, files, services, args, site, run_dir):
    samples = {service.name: {"cold": [], "warm": [], "version": []} for service in services}
    sizes = {service.name: {"encoded": 0, "decoded": 0} for service in services}
    latest = ""
    for round_index in range(args.warmup + args.rounds):
        latest = prepare_round(site, run_dir, round_index)
        rotated = services[round_index % len(services):] + services[:round_index % len(services)]
        for service in rotated:
            path = f"/min/?b={latest}&f={files}&{round_index + 1}"
            cold, warm, version = measure_round(service, path)
            if round_index < args.warmup:
                continue
            if cold["status"] != 200 or warm["status"] != 200 or version["status"] != 200:
                sys.exit(
                    f"{service.name} {kind} 第 {round_index} 轮状态异常："
                    f"{cold['status']}/{warm['status']}/{version['status']}"
                )
            samples[service.name]["cold"].append(cold["elapsed_ms"])
            samples[service.name]["warm"].append(warm["elapsed_ms"])
            samples[service.name]["version"].append(version["elapsed_ms"])
            sizes[service.name] = {"encoded": cold["encoded"], "decoded": cold["decoded"]}
    return samples, sizes, latest


def benchmark_kind(kind, files, services, args, site, run_dir):
    samples, sizes, latest = collect_samples(kind, files, services, args, site, run_dir)
    path = f"/min/?b={latest}&f={files}"
    return {
        service.name: {
            "cold": summarize(samples[service.name]["cold"]),
            "warm": summarize(samples[service.name]["warm"]),
            "version": summarize(samples[service.name]["version"]),
            "size": sizes[service.name],
            "concurrency": measure_concurrency(service, path, args.concurrency),
        }
        for service in services
    }


def build_services(args):
    services = [
        Service("php", args.php, args.php_container),
        Service("rust", args.rust, args.rust_container),
        Service("cpp", args.cpp, args.cpp_container),
    ]
    available = [service for service in services if service.url]
    if not available:
        sys.exit("至少提供一个服务地址。")
    return available


def command_output(command):
    try:
        return subprocess.run(
            command, capture_output=True, text=True, timeout=20, check=True
        ).stdout.strip()
    except (subprocess.SubprocessError, OSError):
        return ""


def cpu_model():
    if platform.system() == "Darwin":
        return command_output(["sysctl", "-n", "machdep.cpu.brand_string"])
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or "unknown"


def environment_fingerprint(services, shared_container):
    images = {}
    php_container = shared_container
    if shared_container:
        images["minify-all"] = command_output(
            ["docker", "inspect", "-f", "{{.Image}}", shared_container]
        )
    else:
        for image in ("minify-php", "minify-rust", "minify-cpp"):
            images[image] = command_output(["docker", "image", "inspect", "-f", "{{.Id}}", image])
        php_service = next((service for service in services if service.name == "php"), None)
        php_container = php_service.container if php_service else None
    return {
        "cpu": cpu_model(),
        "docker": command_output(["docker", "--version"]),
        "images": images,
        "php_version": command_output(
            ["docker", "exec", php_container, "php", "-r", "echo PHP_VERSION;"]
        ) if php_container else "",
        "git_commit": command_output(["git", "rev-parse", "HEAD"]) or "unknown",
        "git_dirty": bool(command_output(["git", "status", "--porcelain"])),
    }


def collect(args):
    services = build_services(args)
    site = args.site.resolve()
    run_dir = f"bench-{uuid.uuid4().hex[:8]}"
    fingerprint = environment_fingerprint(services, args.container)
    try:
        before = {} if args.container else {
            service.name: cgroup_snapshot(service.container) for service in services
        }
        started = time.perf_counter()
        benchmarks = {
            "js": benchmark_kind("js", "js0.js,js1.js,js2.js", services, args, site, run_dir),
            "css": benchmark_kind("css", "css0.css,css1.css", services, args, site, run_dir),
        }
        wall_seconds = time.perf_counter() - started
        after = {} if args.container else {
            service.name: cgroup_snapshot(service.container) for service in services
        }
        resources = {
            name: {
                "cpu_ms": round((end["cpu_us"] - before[name]["cpu_us"]) / 1000, 3),
                "peak_rss_mib": round(end["peak_bytes"] / (1024 * 1024), 2),
            }
            for name, end in after.items()
            if end and before.get(name)
        }
        return {
            "generated_at": datetime.now(timezone.utc).isoformat(),
            "environment": {
                "platform": platform.platform(),
                "python": platform.python_version(),
                "rounds": args.rounds,
                "warmup": args.warmup,
                "concurrency": args.concurrency,
                "wall_seconds": round(wall_seconds, 3),
                "js_files": "3 个，约 108 KiB",
                "css_files": "2 个，约 32 KiB",
                "fingerprint": fingerprint,
            },
            "services": {service.name: service.url for service in services},
            "results": benchmarks,
            "resources": resources,
        }
    finally:
        shutil.rmtree(site / run_dir, ignore_errors=True)


def ratio(measurement, baseline):
    return round(measurement / baseline, 2) if baseline else 0.0


def markdown_latency(kind, title, document, services):
    lines = ["", f"## {title}", "", "| 实现 | 冷生成 | 热命中 | 仅改版本 | 冷生成相对 PHP |", "| --- | ---: | ---: | ---: | ---: |"]
    baseline = document["results"][kind].get("php", {}).get("cold", {}).get("median_ms")
    for service in services:
        metrics = document["results"][kind][service]
        cold, warm, version = metrics["cold"], metrics["warm"], metrics["version"]
        relative = ratio(cold["median_ms"], baseline) if service != "php" and baseline else 1.0
        lines.append(
            f"| {service.upper()} | {cold['median_ms']} / {cold['p95_ms']} | "
            f"{warm['median_ms']} / {warm['p95_ms']} | {version['median_ms']} / {version['p95_ms']} | {relative} |"
        )
    return lines


def markdown_size(kind, document, services):
    workers = document["environment"]["concurrency"]
    lines = [
        "",
        f"| 实现 | 压缩后字节 | gzip 字节 | {workers} 路并发总耗时 | 成功 | 正文种类 |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for service in services:
        metrics = document["results"][kind][service]
        size, concurrency = metrics["size"], metrics["concurrency"]
        lines.append(
            f"| {service.upper()} | {size['decoded']} | {size['encoded']} | "
            f"{concurrency['total_ms']} | {concurrency['success']}/{concurrency['requests']} | {concurrency['unique_bodies']} |"
        )
    return lines


def markdown_kind(kind, title, document, services):
    return markdown_latency(kind, title, document, services) + markdown_size(kind, document, services)


def markdown_resources(document, services):
    if not document["resources"]:
        return []
    lines = ["", "## 资源", "", "| 实现 | CPU 累计毫秒 | 峰值 RSS MiB |", "| --- | ---: | ---: |"]
    for service in services:
        stats = document["resources"].get(service)
        if stats:
            lines.append(f"| {service.upper()} | {stats['cpu_ms']} | {stats['peak_rss_mib']} |")
    lines.extend(["", "CPU 与峰值内存取容器 cgroup 统计，包含同一容器内的工作进程；不代表线上多机或多进程吞吐。"])
    return lines


def markdown(document):
    environment = document["environment"]
    services = list(document["services"])
    lines = [
        "# Minify 三语言 HTTP 性能实测",
        "",
        f"环境：{environment['platform']}，每种资源预热 {environment['warmup']} 轮、测量 "
        f"{environment['rounds']} 轮，总耗时 {environment['wall_seconds']} 秒。"
        f"JS {environment['js_files']}，CSS {environment['css_files']}。",
    ]
    fingerprint = environment.get("fingerprint", {})
    if fingerprint:
        lines.append(
            f"指纹：CPU {fingerprint.get('cpu') or '未知'}，{fingerprint.get('docker') or 'Docker 未知'}，"
            f"PHP {fingerprint.get('php_version') or '未知'}，commit {fingerprint.get('git_commit')}，"
            f"工作区{'有未提交变更' if fingerprint.get('git_dirty') else '干净'}。"
        )
    lines.append("")
    lines.append("单位为毫秒，取中位数 / P95。冷生成每轮使用新目录与唯一版本号；热命中重复同一 URL；仅改版本号保持文件不变。")
    lines.extend(markdown_kind("js", "JS", document, services))
    lines.extend(markdown_kind("css", "CSS", document, services))
    lines.extend(markdown_resources(document, services))
    lines.extend([
        "",
        "## 说明",
        "",
        "- 冷生成包含读取、合并、代码压缩、gzip 9 与首次产物落盘，未包含 URL 解析和网络传输之外的额外等待。",
        "- 热命中与仅改版本号测量已有产物复用；三者都使用新的 TCP 连接。",
        "- 并发请求使用不同版本号命中同一产物，检查成功数和正文一致性。",
        "- 数据只代表当前 Docker 环境，不能直接换算为线上 PHP-FPM、Apache 多进程或容器内存上限。",
    ])
    return "\n".join(lines) + "\n"


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--site", required=True, type=Path, help="容器挂载的站点根目录")
    parser.add_argument("--php", help="PHP 服务源地址")
    parser.add_argument("--php-container", help="PHP 容器名，用于读取 cgroup")
    parser.add_argument("--rust", help="Rust 服务源地址")
    parser.add_argument("--rust-container", help="Rust 容器名")
    parser.add_argument("--cpp", help="C++ 服务源地址")
    parser.add_argument("--cpp-container", help="C++ 容器名")
    parser.add_argument("--container", help="单容器部署时用于读取镜像与 PHP 版本，不按服务拆分资源")
    parser.add_argument("--rounds", type=int, default=30, help="每种资源的冷生成轮数")
    parser.add_argument("--warmup", type=int, default=2, help="预热轮数，不计入统计")
    parser.add_argument("--concurrency", type=int, default=32, help="并发请求数")
    parser.add_argument("--output", type=Path, help="结果 JSON")
    parser.add_argument("--markdown", type=Path, help="性能报告 Markdown")
    return parser.parse_args()


def main():
    args = parse_args()
    if not args.site.is_dir():
        sys.exit(f"站点目录不存在：{args.site}")
    document = collect(args)
    if args.output:
        args.output.write_text(json.dumps(document, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    report = markdown(document)
    if args.markdown:
        args.markdown.write_text(report, encoding="utf-8")
    print(report)


if __name__ == "__main__":
    main()
