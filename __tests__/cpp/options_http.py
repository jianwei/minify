#!/usr/bin/env python3
"""启动独立 C++ 进程，验证配置、兼容代理和缓存的 HTTP 行为。"""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
from threading import Barrier, Event, Thread
import time


sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "rust"))
from http_compare import fetch, put


HOST = "127.0.0.1"
LOOKUP_ALPHA = "?f=assets/a.js"
LOOKUP_BETA = "?b=assets&f=b.js"
PROXY_CHALLENGE = 'Digest realm="Builder fixture", nonce="local"'
FIXTURE_AUTH = 'Digest username="fixture"'


def status_and_body(endpoint, target, expected, headers=None):
    status, result_headers, body = fetch(endpoint, target, headers)
    assert status == expected, (target, status, expected, body)
    return result_headers, body


def reserve_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.bind((HOST, 0))
        return probe.getsockname()[1]


def wait_ready(process, port):
    deadline = time.monotonic() + 10
    wakeup = Event()
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"C++ 服务提前退出，退出码 {process.returncode}")
        try:
            with socket.create_connection((HOST, port), timeout=0.1):
                return
        except OSError:
            wakeup.wait(0.02)
    raise RuntimeError(f"C++ 服务未开始监听 {HOST}:{port}")


def prepare_fixture(doc_root):
    put(doc_root / "assets" / "a.js", "var alpha = [1];\n// preserve in concat\n")
    put(doc_root / "assets" / "b.js", "var beta = [2];\n")
    put(doc_root / "assets" / "cached.js", 'var cached = "persistent cache artifact";\n')
    put(doc_root / "assets" / "theme.css", ".theme { background-image: url('../img/mark.svg'); }\n")
    put(doc_root / "img" / "mark.svg", '<svg xmlns="http://www.w3.org/2000/svg"/>')


@contextmanager
def service(binary, work, **overrides):
    port = reserve_port()
    doc_root = work / "assets-root"
    cache = work / "cache"
    static = work / "static"
    cache.mkdir(parents=True)
    static.mkdir()
    prepare_fixture(doc_root)
    config = {
        "listen": f"{HOST}:{port}",
        "doc_root": str(doc_root),
        "cache_dir": str(cache),
        "static_dir": str(static),
        "groups": {
            "ordered": ["//assets/a.js", "//assets/b.js"],
            "theme": ["//assets/theme.css"],
        },
        "workers": 4,
        "memory_mib": 8,
        "disk_mib": 16,
        **overrides,
    }
    config_path = work / "minify-config.json"
    config_path.write_text(json.dumps(config), encoding="utf-8")
    env = {name: value for name, value in os.environ.items() if not name.startswith("MINIFY_")}
    env["MINIFY_CONFIG"] = str(config_path)
    log_path = work / "process.log"
    with log_path.open("wb") as log:
        process = subprocess.Popen([str(binary)], env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            wait_ready(process, port)
            yield f"http://{HOST}:{port}/min/", cache, static
        except Exception:
            logs = log_path.read_text(encoding="utf-8", errors="replace")
            if logs:
                print(f"C++ 测试服务日志\n{logs}", file=sys.stderr, end="")
            raise
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)


def check_asset_selection_and_modes(endpoint):
    _, first = status_and_body(endpoint, LOOKUP_ALPHA, 200)
    _, second = status_and_body(endpoint, LOOKUP_BETA, 200)
    _, grouped = status_and_body(endpoint, "?g=ordered", 200)
    assert b"alpha" in first and b"beta" not in first, first
    for value in ("bytes=0-1", "bytes=12345678-", "bad"):
        _, complete = status_and_body(endpoint, LOOKUP_ALPHA, 200, {"Range": value})
        assert complete == first, (value, complete)
    assert b"beta" in second and b"alpha" not in second, second
    assert b"alpha" in grouped and b"beta" in grouped and grouped.index(b"alpha") < grouped.index(b"beta"), grouped
    _, combined = status_and_body(endpoint, "?g=ordered&f=assets/cached.js", 200)
    assert b"persistent cache artifact" in combined and combined.index(b"beta") < combined.index(b"cached"), combined

    normal, body = status_and_body(endpoint, LOOKUP_ALPHA, 200)
    debug, numbered = status_and_body(
        endpoint, LOOKUP_ALPHA + "&debug", 200, {"If-None-Match": normal["etag"]},
    )
    assert debug["cache-control"] == "max-age=0" and "expires" not in debug, debug
    assert b"preserve in concat" in numbered and b"a.js" in numbered and numbered != body, numbered

    cookie_debug, cookie_body = status_and_body(
        endpoint, LOOKUP_ALPHA, 200, {"Cookie": "minifyDebug=assets%2F%3F.js"},
    )
    assert cookie_body == numbered and cookie_debug["cache-control"] == "max-age=0", cookie_debug
    _, disabled = status_and_body(endpoint, "builder/", 200)
    assert b"This application is not enabled" in disabled, disabled
    disabled_check, _ = status_and_body(endpoint, "builder/ocCheck.php", 302)
    assert disabled_check["location"] == "/", disabled_check
    status_and_body(endpoint, "does-not-exist", 404)
    print("通过 f、b、g、调试参数和 Cookie、Builder 默认关闭、未知路径")


def check_groups_only_and_concat(endpoint):
    status_and_body(endpoint, LOOKUP_BETA, 400)
    _, grouped = status_and_body(endpoint, "?g=ordered", 200)
    _, appended = status_and_body(endpoint, "?g=ordered&f=assets/cached.js", 200)
    assert b"var alpha = [1];" in grouped and b"preserve in concat" in grouped, grouped
    assert b"var beta = [2];" in grouped and grouped == appended, appended
    _, css = status_and_body(endpoint, "?g=theme", 200)
    assert b".theme { background-image:" in css and b"/img/mark.svg" in css, css
    _, disabled = status_and_body(endpoint, "static/42/f=assets/theme.css", 200)
    assert b"static serving is not enabled" in disabled, disabled
    print("通过 groups_only、concat_only 下的 JS 和 CSS、静态默认关闭")


def disk_artifacts(directory):
    return {
        path.relative_to(directory).as_posix(): path.read_bytes()
        for path in directory.rglob("*")
        if path.is_file()
    }


def check_concurrency_and_versions(endpoint, cached):
    query = "?f=assets/cached.js"
    jobs = 8
    start = Barrier(jobs)
    request_headers = {"Accept-Encoding": "gzip"}

    def parallel(_):
        start.wait(timeout=5)
        return status_and_body(endpoint, query, 200, request_headers)

    before = disk_artifacts(cached)
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        outputs = list(pool.map(parallel, range(jobs)))
    initial = outputs[0][1]
    for headers, compressed in outputs:
        assert headers["content-encoding"] == "gzip", headers
        assert compressed == initial, "并发同一资源应返回同一产物"
    assert b"persistent cache artifact" in gzip.decompress(initial), initial
    stored = disk_artifacts(cached)
    assert stored != before, "普通请求应生成磁盘缓存产物"
    for suffix in ("&20261213", "&20261214", "&v=20261214"):
        headers, compressed = status_and_body(endpoint, query + suffix, 200, request_headers)
        assert headers["cache-control"] == "max-age=31536000", headers
        assert compressed == initial, "版本号变化应复用已有 gzip 正文"
    assert disk_artifacts(cached) == stored, "版本号变化不应产生新的磁盘缓存文件"
    print("通过首次并发生成，与数字或 v 参数变化后的持久化产物复用")


def check_static(endpoint, directory):
    (directory / "42").mkdir()
    result, body = status_and_body(endpoint, "static/41/f=assets/theme.css", 301)
    assert not body and result["location"] == "/min/static/42/f=assets/theme.css", result
    target = result["location"].removeprefix("/min/")
    cached, plain = status_and_body(endpoint, target, 200)
    assert cached["cache-control"] == "max-age=31536000", cached
    assert b"/img/mark.svg" in plain and b"../img/mark.svg" not in plain, plain
    headers, compressed = status_and_body(endpoint, target, 200, {"Accept-Encoding": "gzip"})
    assert headers["content-encoding"] == "gzip" and gzip.decompress(compressed) == plain, headers
    # 静态生成首答直接返回正文，条件头从服务已有产物的分支取得。
    headers, existing = status_and_body(endpoint, target, 200)
    assert existing == plain, existing
    _, empty = status_and_body(endpoint, target, 304, {"If-None-Match": headers["etag"]})
    assert not empty, empty
    print("通过静态版本归一化、生成、再次读取、CSS URL、gzip 与条件请求")


class BuilderOrigin(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/min/builder/?eof":
            self.close_connection = True
            return
        if not self.path.startswith("/min/builder/"):
            self.send_error(404)
            return
        if self.headers.get("Authorization") != FIXTURE_AUTH:
            self.send_response(401)
            self.send_header("WWW-Authenticate", PROXY_CHALLENGE)
            body = b"Builder fixture authentication"
        else:
            self.send_response(200)
            self.send_header("Vary", "Accept-Encoding")
            self.send_header("X-Origin-Case", "builder")
            self.send_header("Connection", "X-Origin-Hop")
            self.send_header("X-Origin-Hop", "strip-me")
            body = json.dumps({
                "target": self.path,
                "authorization": self.headers.get("Authorization"),
                "cookie": self.headers.get("Cookie"),
                "hop": self.headers.get("X-Client-Hop"),
            }).encode()
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        pass


@contextmanager
def builder_origin():
    with ThreadingHTTPServer((HOST, 0), BuilderOrigin) as origin:
        thread = Thread(target=origin.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://{HOST}:{origin.server_port}"
        finally:
            origin.shutdown()
            thread.join(timeout=5)


def check_builder_proxy(endpoint):
    status_and_body(endpoint, "builder/?eof", 502)
    query = "builder/?echo=%E8%B5%84%E6%BA%90%2B%25&b=a&f=a.js,b.js&f=last.js&123"
    headers, _ = status_and_body(endpoint, query, 401)
    assert headers["www-authenticate"] == PROXY_CHALLENGE, headers
    headers, body = status_and_body(endpoint, query, 200, {
        "Authorization": FIXTURE_AUTH,
        "Cookie": "fixture=1",
        "Connection": "X-Client-Hop",
        "X-Client-Hop": "strip-me",
    })
    assert headers["vary"] == "Accept-Encoding" and headers["x-origin-case"] == "builder", headers
    assert "x-origin-hop" not in headers, headers
    assert json.loads(body) == {
        "target": "/min/" + query,
        "authorization": FIXTURE_AUTH,
        "cookie": "fixture=1",
        "hop": None,
    }, body
    print("通过 Builder 认证挑战、原始 URL、请求头和代理逐跳头清理")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="编译后的 minify-cpp 可执行文件")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="minify-cpp-options-") as temp:
        root = Path(temp)
        with service(binary, root / "default", allow_debug=True, enable_static=True) as (
            endpoint, cache, static,
        ):
            check_asset_selection_and_modes(endpoint)
            check_concurrency_and_versions(endpoint, cache)
            check_static(endpoint, static)
        with service(binary, root / "groups", groups_only=True, concat_only=True) as (endpoint, _, _):
            check_groups_only_and_concat(endpoint)
        with builder_origin() as origin:
            with service(binary, root / "builder", enable_builder=True, compat_origin=origin) as (
                endpoint, _, _,
            ):
                check_builder_proxy(endpoint)


if __name__ == "__main__":
    main()
