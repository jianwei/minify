#!/usr/bin/env python3
"""验证 PHP、Rust、C++ 共享同一份产物缓存。"""

import argparse
import gzip
import http.client
import subprocess
import sys
import uuid
from urllib.parse import urlsplit


def fetch(origin, path, accept_encoding="identity"):
    url = urlsplit(origin)
    connection = http.client.HTTPConnection(url.hostname, url.port or 80, timeout=20)
    try:
        connection.request("GET", path, headers={"Accept-Encoding": accept_encoding})
        response = connection.getresponse()
        body = response.read()
        if response.status != 200:
            raise SystemExit(f"{origin} 返回 {response.status}")
        if "gzip" in response.getheader("Content-Encoding", ""):
            body = gzip.decompress(body)
        return body
    finally:
        connection.close()


def write_probe(container, relative, content):
    command = [
        "docker", "exec", "-i", "-u", "www-data", container, "sh", "-c",
        'cat > "$1"', "_", f"/mutable/{relative.rsplit('/', 1)[-1]}",
    ]
    subprocess.run(command, input=content.encode("utf-8"), check=True, timeout=20)


def remove_probe(container, relative):
    subprocess.run(
        ["docker", "exec", "-u", "www-data", container, "rm", "-f",
         f"/mutable/{relative.rsplit('/', 1)[-1]}"],
        check=True, timeout=20
    )


def shared_files(container, directory):
    result = subprocess.run(
        ["docker", "exec", container, "sh", "-c", f"find {directory} -type f | wc -l"],
        capture_output=True, text=True, check=True, timeout=20
    )
    return int(result.stdout.strip())


def check(condition, message):
    print(("通过：" if condition else "失败：") + message)
    if not condition:
        raise SystemExit(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--php", required=True)
    parser.add_argument("--rust", required=True)
    parser.add_argument("--cpp", required=True)
    parser.add_argument("--container", required=True)
    parser.add_argument("--shared-dir", default="/opt/tuniu/minify_cache/shared/shared-v1")
    args = parser.parse_args()
    relative = f"__mutable/shared-{uuid.uuid4().hex}.js"
    path = f"/min/?f={relative}&{uuid.uuid4().hex[:8]}"
    try:
        write_probe(args.container, relative, "var sharedProbe = 1;\n// shared\n")
        php_body = fetch(args.php, path)
        rust_body = fetch(args.rust, path)
        cpp_body = fetch(args.cpp, path)
        check(php_body == rust_body == cpp_body, "PHP 生成后 Rust/C++ 返回相同正文")
        check(b"sharedProbe=1" in php_body, "正文来自共享缓存")

        gzip_bodies = [
            fetch(args.php, path, "gzip"),
            fetch(args.rust, path, "gzip"),
            fetch(args.cpp, path, "gzip"),
        ]
        check(gzip_bodies[0] == gzip_bodies[1] == gzip_bodies[2], "gzip 产物三端一致")

        count = shared_files(args.container, args.shared_dir)
        check(count >= 1, f"共享目录存在产物：{count} 个文件")

        write_probe(args.container, relative, "var sharedProbe = 2;\n// changed\n")
        changed = [fetch(args.php, path), fetch(args.rust, path), fetch(args.cpp, path)]
        check(changed[0] == changed[1] == changed[2], "内容变化后三端仍返回相同新正文")
        check(b"sharedProbe=2" in changed[0], "新正文已重新生成")
    finally:
        remove_probe(args.container, relative)
    return 0


if __name__ == "__main__":
    sys.exit(main())
