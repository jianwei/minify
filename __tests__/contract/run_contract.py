#!/usr/bin/env python3
"""按功能清单对 PHP、Rust、C++ 三个 Minify 服务执行黑盒契约测试。

Rust 与 C++ 只请求原生服务：通过记为 NATIVE，失败记为 FAIL。
"""

import argparse
import concurrent.futures
import copy
import gzip
import http.client
import json
import os
import platform
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Optional
from urllib.parse import urlsplit

TIMEOUT_SECONDS = 15
PASS = "PASS"
FAIL = "FAIL"
NOT_APPLICABLE = "N/A"
NATIVE = "NATIVE"
PHP_ONLY = "PHP-ONLY"


@dataclass(frozen=True)
class RunConfig:
    site: Path
    node: str
    container: Optional[str] = None


@dataclass(frozen=True)
class Implementation:
    name: str
    origin: Optional[str]


@dataclass(frozen=True)
class RequestContext:
    origin: str
    feature: dict
    config: RunConfig


def fetch(origin, feature, extra_headers=None, path=None):
    """新建 TCP 连接请求一次，返回状态、响应头和按原样读取的正文。"""
    url = urlsplit(origin)
    if url.scheme != "http" or not url.hostname:
        raise ValueError(f"服务地址无效：{origin}")
    request = feature["request"]
    headers = dict(request.get("headers", {}))
    if extra_headers:
        headers.update(extra_headers)
    connection = http.client.HTTPConnection(url.hostname, url.port or 80, timeout=TIMEOUT_SECONDS)
    body = b"" if request.get("method", "GET") == "POST" else None
    started = time.perf_counter()
    try:
        connection.request(
            request.get("method", "GET"), path or request["path"], body=body, headers=headers
        )
        response = connection.getresponse()
        payload = response.read()
        elapsed_ms = (time.perf_counter() - started) * 1000
        return {
            "status": response.status,
            "headers": {name.lower(): value for name, value in response.getheaders()},
            "body": payload,
            "elapsed_ms": round(elapsed_ms, 3),
        }
    finally:
        connection.close()


def text(body):
    return body.decode("utf-8", "replace")


def check_js_syntax(body, node):
    with tempfile.NamedTemporaryFile("wb", suffix=".js", delete=False) as handle:
        handle.write(body)
        path = handle.name
    try:
        completed = subprocess.run(
            [node, "--check", path], stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30
        )
        if completed.returncode != 0:
            return [f"Node 语法检查失败：{text(completed.stderr).strip()[:200]}"]
        return []
    finally:
        Path(path).unlink(missing_ok=True)


def check_status_headers(expect, response):
    failures = []
    expected_status = expect.get("status")
    if expected_status is not None:
        allowed = expected_status if isinstance(expected_status, list) else [expected_status]
        if response["status"] not in allowed:
            failures.append(f"状态码 {response['status']}，期望 {allowed}")
    for name, expected in expect.get("header", {}).items():
        actual = response["headers"].get(name.lower())
        if actual != expected:
            failures.append(f"响应头 {name}={actual!r}，期望 {expected!r}")
    for name, expected in expect.get("header_contains", {}).items():
        actual = response["headers"].get(name.lower(), "")
        if expected not in actual:
            failures.append(f"响应头 {name}={actual!r} 不包含 {expected!r}")
    return failures


def check_body(expect, response, site):
    failures = []
    body_text = text(response["body"])
    for fragment in expect.get("body_contains", []):
        if fragment not in body_text:
            failures.append(f"正文缺少 {fragment!r}")
    for fragment in expect.get("body_not_contains", []):
        if fragment in body_text:
            failures.append(f"正文不应包含 {fragment!r}")
    if "body_equals_text" in expect and body_text != expect["body_equals_text"]:
        failures.append(f"正文 {body_text!r} 与期望不一致")
    if "body_equals_file" in expect:
        expected_body = (site / expect["body_equals_file"]).read_bytes()
        if response["body"] != expected_body:
            failures.append(f"正文与 {expect['body_equals_file']} 不一致")
    if expect.get("body_empty") and response["body"]:
        failures.append(f"正文应为空，实际 {len(response['body'])} 字节")
    if "order" in expect:
        positions = [body_text.find(fragment) for fragment in expect["order"]]
        if any(position < 0 for position in positions):
            failures.append(f"正文缺少顺序成员 {expect['order']}")
        elif positions != sorted(positions):
            failures.append(f"正文顺序不符合 {expect['order']}")
    return failures


def check_conditional(expect, context, response):
    rule = expect["conditional"]
    header = response["headers"].get(rule["response_header"])
    if not header:
        return [f"响应缺少 {rule['response_header']}"]
    conditional = fetch(context.origin, context.feature, {rule["request_header"]: header})
    failures = []
    if conditional["status"] != rule["status"]:
        failures.append(f"条件请求状态 {conditional['status']}，期望 {rule['status']}")
    if rule.get("body_empty") and conditional["body"]:
        failures.append("条件请求正文应为空")
    return failures


def check_gzip(expect, response):
    if not expect.get("gzip"):
        return []
    encoding = response["headers"].get("content-encoding", "")
    if "gzip" not in encoding:
        return [f"Content-Encoding={encoding!r} 不是 gzip"]
    try:
        gzip.decompress(response["body"])
    except OSError as error:
        return [f"gzip 解压失败：{error}"]
    return []


def check_gzip_identity(expect, response, context):
    if not expect.get("gzip_matches_identity"):
        return []
    identity = fetch(context.origin, context.feature, {"Accept-Encoding": "identity"})
    if gzip.decompress(response["body"]) != identity["body"]:
        return ["gzip 解压结果与 identity 正文不一致"]
    return []


def check_reuse(expect, response, context):
    failures = []
    if expect.get("repeat_identical"):
        repeated = fetch(context.origin, context.feature)
        if repeated["status"] != response["status"] or repeated["body"] != response["body"]:
            failures.append("重复请求的状态或正文与首次不同")
    if "version_identical" in expect:
        version = expect["version_identical"]
        versioned = fetch(context.origin, context.feature, path=f"{context.feature['request']['path']}&{version}")
        if versioned["status"] != response["status"] or versioned["body"] != response["body"]:
            failures.append(f"版本号 {version} 请求的状态或正文与首次不同")
    return failures


def check_transport(expect, response, context):
    failures = check_gzip(expect, response)
    failures.extend(check_gzip_identity(expect, response, context))
    failures.extend(check_reuse(expect, response, context))
    if "conditional" in expect:
        failures.extend(check_conditional(expect, context, response))
    if expect.get("js_syntax"):
        failures.extend(check_js_syntax(response["body"], context.config.node))
    if "concurrency" in expect:
        failures.extend(check_concurrency(expect["concurrency"], context, response))
    return failures


def check_concurrency(workers, context, baseline):
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
        results = list(pool.map(lambda _: fetch(context.origin, context.feature), range(workers)))
    failures = []
    for index, response in enumerate(results):
        if response["status"] != baseline["status"]:
            failures.append(f"并发第 {index + 1} 个请求状态 {response['status']} 与基准不同")
        if response["body"] != baseline["body"]:
            failures.append(f"并发第 {index + 1} 个请求正文与基准不同")
    return failures


def evaluate(expect, response, context):
    failures = check_status_headers(expect, response)
    failures.extend(check_body(expect, response, context.config.site))
    failures.extend(check_transport(expect, response, context))
    return failures


def wait_for_marker(context, marker):
    """等待跨挂载写入同步到容器，超时后返回最后一次响应。"""
    deadline = time.monotonic() + 5
    while True:
        response = fetch(context.origin, context.feature)
        if marker in text(response["body"]):
            return response
        if time.monotonic() >= deadline:
            return response
        time.sleep(0.02)


def write_mutation_file(config, relative, content, timestamp):
    if config.container:
        command = [
            "docker", "exec", "-i", "-u", "www-data", config.container, "sh", "-c",
            'cat > "$1"; touch -d "@$2" "$1"', "_", f"/mutable/{relative.rsplit('/', 1)[-1]}",
            str(int(timestamp)),
        ]
        subprocess.run(command, input=content.encode("utf-8"), check=True, timeout=20)
        return
    path = config.site / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    os.utime(path, (timestamp, timestamp))


def remove_mutation_file(config, relative):
    if config.container:
        subprocess.run(
            ["docker", "exec", "-u", "www-data", config.container, "rm", "-f", f"/mutable/{relative.rsplit('/', 1)[-1]}"],
            check=True, timeout=20
        )
        return
    (config.site / relative).unlink(missing_ok=True)


def run_mutation(context):
    rule = context.feature["expect"]["mutate_file"]
    port = urlsplit(context.origin).port or 0
    relative = rule["path"].replace(".js", f"-{port}.js")
    feature = copy.deepcopy(context.feature)
    feature["request"]["path"] = feature["request"]["path"].replace(rule["path"], relative)
    context = RequestContext(context.origin, feature, context.config)
    timestamp = time.time()
    try:
        write_mutation_file(context.config, relative, rule["first"], timestamp)
        first_marker = rule.get("first_marker", rule["first"].strip())
        first = wait_for_marker(context, first_marker)
        failures = check_status_headers(context.feature["expect"], first)
        if first_marker not in text(first["body"]):
            failures.append("首次内容未出现在响应中")
        previous = timestamp + 1 + port % 100
        write_mutation_file(context.config, relative, rule["second"], previous)
        second = wait_for_marker(context, rule["marker"])
        failures.extend(check_status_headers(context.feature["expect"], second))
        if rule["marker"] not in text(second["body"]):
            failures.append(f"内容变化后正文缺少 {rule['marker']!r}")
        return failures
    finally:
        remove_mutation_file(context.config, relative)


def run_round(context):
    if "mutate_file" in context.feature.get("expect", {}):
        return run_mutation(context)
    return evaluate(context.feature.get("expect", {}), fetch(context.origin, context.feature), context)


def classify(feature, implementation, config):
    if not implementation.origin:
        return {"result": NOT_APPLICABLE, "detail": "未提供该实现的服务地址"}
    failures = run_round(RequestContext(implementation.origin, feature, config))
    if failures:
        return {"result": FAIL, "detail": "; ".join(failures)}
    return {"result": NATIVE, "detail": ""}


def php_outcome(feature, args, config, entry):
    if not args.php or feature["applies"]["php"] == "n/a":
        entry["php"] = NOT_APPLICABLE
        return
    failures = run_round(RequestContext(args.php, feature, config))
    entry["php"] = PASS if not failures else FAIL
    if failures:
        entry["note"] = "; ".join(failures)


def run_feature(feature, args, config):
    entry = {
        "id": feature["id"],
        "name": feature["name"],
        "category": feature["category"],
        "note": feature.get("note", ""),
    }
    if "request" not in feature:
        entry["php"] = PHP_ONLY if args.php else NOT_APPLICABLE
        entry["rust"] = {"result": NOT_APPLICABLE, "detail": entry["note"]}
        entry["cpp"] = {"result": NOT_APPLICABLE, "detail": entry["note"]}
        return entry
    php_outcome(feature, args, config, entry)
    implementations = (
        Implementation("rust", args.rust),
        Implementation("cpp", args.cpp),
    )
    for implementation in implementations:
        entry[implementation.name] = classify(feature, implementation, config)
    return entry


def run(args):
    features = json.loads(args.features.read_text(encoding="utf-8"))["features"]
    config = RunConfig(site=args.site.resolve(), node=args.node, container=args.container)
    return [run_feature(feature, args, config) for feature in features]


def count_values(results, name):
    counts = {PASS: 0, FAIL: 0, NOT_APPLICABLE: 0, PHP_ONLY: 0}
    for entry in results:
        outcome = entry["php"] if name == "php" else entry[name]["result"]
        counts[outcome if outcome in counts else FAIL] += 1
    return counts


def count_implementations(results, name):
    counts = {NATIVE: 0, FAIL: 0, NOT_APPLICABLE: 0}
    for entry in results:
        counts[entry[name]["result"]] += 1
    return counts


def failure_rows(results):
    return [
        entry
        for entry in results
        if entry["php"] == FAIL
        or entry["rust"]["result"] == FAIL
        or entry["cpp"]["result"] == FAIL
    ]


def markdown(results):
    lines = [
        "# Minify 三语言功能契约结果",
        "",
        "| 编号 | 名称 | 类别 | PHP | Rust | C++ | 说明 |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    for entry in results:
        note = entry.get("note", "").replace("|", "\\|")
        lines.append(
            f"| {entry['id']} | {entry['name']} | {entry['category']} | "
            f"{entry['php']} | {entry['rust']['result']} | {entry['cpp']['result']} | {note} |"
        )
    lines.extend(["", "## 汇总", "", "| 实现 | 通过 | 失败 | 不适用 |", "| --- | ---: | ---: | ---: |"])
    php = count_values(results, "php")
    lines.append(f"| PHP | {php['PASS']} | {php['FAIL']} | {php['N/A']} |")
    for name in ("rust", "cpp"):
        counts = count_implementations(results, name)
        lines.append(f"| {name.upper()} | {counts['NATIVE']} | {counts['FAIL']} | {counts['N/A']} |")
    if php["PHP-ONLY"]:
        lines.extend(["", f"PHP 独有、由独立脚本验证的功能：{php['PHP-ONLY']} 项。"])
    failures = failure_rows(results)
    if failures:
        lines.extend(["", "## 失败明细", ""])
        for entry in failures:
            lines.append(f"- {entry['id']} {entry['name']}：{entry.get('note', '') or '见各端 detail'}")
    return "\n".join(lines) + "\n"


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--features", type=Path, default=Path(__file__).with_name("features.json"))
    parser.add_argument("--site", required=True, type=Path, help="fixtures 站点根目录")
    parser.add_argument("--php", help="PHP 服务源地址，例如 http://127.0.0.1:8091")
    parser.add_argument("--rust", help="Rust 服务源地址")
    
    parser.add_argument("--cpp", help="C++ 服务源地址")
    
    parser.add_argument("--node", default="node", help="Node 可执行文件，用于 JS 语法检查")
    parser.add_argument("--container", help="单容器部署的容器名，用于写入可变更测试文件")
    parser.add_argument("--output", type=Path, help="结果 JSON 路径")
    parser.add_argument("--markdown", type=Path, help="Markdown 矩阵路径")
    return parser.parse_args()


def main():
    args = parse_args()
    if not args.site.is_dir():
        sys.exit(f"站点目录不存在：{args.site}")
    results = run(args)
    document = {
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "environment": {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "site": str(args.site),
        },
        "features": results,
    }
    if args.output:
        args.output.write_text(json.dumps(document, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    report = markdown(results)
    if args.markdown:
        args.markdown.write_text(report, encoding="utf-8")
    print(report)
    return 1 if failure_rows(results) else 0


if __name__ == "__main__":
    sys.exit(main())
