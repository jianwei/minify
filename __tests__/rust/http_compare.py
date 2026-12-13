#!/usr/bin/env python3
"""启动对照服务后运行，校验跨实现 HTTP 合同和可执行的 JS 测试样例。"""

import argparse
from email.utils import formatdate
import gzip
import http.client
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
from urllib.parse import quote, urlsplit


FIXTURE_MTIME = 1_700_000_000
COMMON_HEADERS = ("cache-control", "etag", "last-modified", "location", "vary", "content-encoding")
EXPIRING_CACHE = "max-age=31536000"


def fetch(base_url, suffix, headers=None, method="GET"):
    url = urlsplit(base_url)
    connection_class = (
        http.client.HTTPSConnection if url.scheme == "https" else http.client.HTTPConnection
    )
    with_headers = {"Accept-Encoding": "identity", **(headers or {})}
    connection = connection_class(url.hostname, url.port, timeout=10)
    try:
        connection.request(method, url.path + suffix, headers=with_headers)
        result = connection.getresponse()
        response_headers = {key.lower(): value for key, value in result.getheaders()}
        return result.status, response_headers, result.read()
    finally:
        connection.close()


def compare(args, suffix, expected, headers=None, method="GET"):
    php = fetch(args.php, suffix, headers, method)
    rust = fetch(args.rust, suffix, headers, method)
    assert php[0] == expected, (suffix, "PHP 状态与基准不同", php[0], expected)
    assert rust[0] == expected, (suffix, "Rust 状态与基准不同", rust[0], expected)
    for key in COMMON_HEADERS:
        assert php[1].get(key) == rust[1].get(key), (suffix, key, php[1].get(key), rust[1].get(key))
    if expected == 200:
        assert php[1].get("content-type") == rust[1].get("content-type"), (suffix, php[1], rust[1])
    for _, fields, payload in (php, rust):
        if method == "GET" and "content-length" in fields:
            assert int(fields["content-length"]) == len(payload), (suffix, fields, len(payload))
        if "expires" in fields and expected in (200, 304):
            assert "GMT" in fields["expires"], (suffix, fields)
    assert ("expires" in php[1]) == ("expires" in rust[1]), (suffix, php[1], rust[1])
    if expected == 304 or method == "HEAD":
        assert php[2] == rust[2] == b"", (suffix, "无正文响应却含正文")
    if expected == 400:
        assert php[2] == rust[2], (suffix, "错误详情有差异", php[2], rust[2])
    print(f"通过 {method} {suffix} {expected}")
    return php, rust


def put(path, text, stamp=FIXTURE_MTIME):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    os.utime(path, (stamp, stamp))


def test_javascript(args, section, root):
    first = root / "a.js"
    put(first, "globalThis.__fixtures = [1];\n// final comment")
    put(root / "b.js", "globalThis.__fixtures.push(2);")
    put(root / "ready.min.js", "\ufeffvar ready = 4;\r\n")
    legacy = "功能 + 100%.js"
    put(root / legacy, "var a = 1, b = 2; globalThis.__legacyResult = a + ++b;")
    first_query = f"?f={section}/a.js"
    combined_query = f"?b={section}&f=a.js,b.js"
    first_plain = compare(args, first_query, 200)
    first_gzip = compare(args, first_query, 200, {"Accept-Encoding": "gzip"})
    first_alias = compare(args, first_query, 200, {"Accept-Encoding": "x-gzip;q=0.5"})
    no_gzip = compare(args, first_query, 200, {"Accept-Encoding": "gzip;q=0, deflate"})
    for plain, gzipped, aliased, declined in zip(first_plain, first_gzip, first_alias, no_gzip):
        assert gzipped[1]["content-encoding"] == "gzip"
        assert aliased[1]["content-encoding"] == "x-gzip"
        assert gzip.decompress(gzipped[2]) == gzip.decompress(aliased[2]) == plain[2] == declined[2]
        assert b"final comment" not in plain[2]

    combined = compare(args, combined_query, 200)
    escaped = compare(args, f"?f={section}/a.js%2C{section}/b.js", 200)
    last_wins = compare(args, first_query + f"&f={section}/b.js", 200)
    for several, encoded, last in zip(combined, escaped, last_wins):
        assert several[2] == encoded[2], (section, several[2], encoded[2])
        assert several[2].find(b"[1]") < several[2].find(b"push(2)"), several[2]
        assert b"push(2)" in several[2] and b"[1]" in several[2], several[2]
        assert b"push(2)" in last[2] and b"[1]" not in last[2], last[2]
        if args.node_cli:
            subprocess.run(
                [args.node_cli, "-e", several[2].decode() +
                 "\nif (globalThis.__fixtures.join(',') !== '1,2') process.exit(1)"],
                check=True, timeout=10,
            )
    for response in compare(args, f"?f={section}/ready.min.js", 200):
        assert response[2] == b"var ready = 4;", response[2]
    for response in compare(args, f"?f={section}/{quote(legacy)}", 200):
        assert b"__legacyResult" in response[2], response[2]
        if args.node_cli:
            subprocess.run(
                [args.node_cli, "-e", response[2].decode() +
                 "\nif (globalThis.__legacyResult !== 4) process.exit(1)"],
                check=True, timeout=10,
            )

    for nonce in ("&123", "&456", "&v=next", "&v="):
        response_pair = compare(args, first_query + nonce, 200)
        for plain, versioned in zip(first_plain, response_pair):
            assert versioned[1]["cache-control"] == EXPIRING_CACHE
            assert versioned[2] == plain[2]
    assert first_plain[0][1]["cache-control"] == "max-age=1800"

    source_tag = first_plain[0][1]["etag"]
    gzip_tag = first_gzip[0][1]["etag"]
    source_date = first_plain[0][1]["last-modified"]
    compare(args, first_query, 304, {"If-None-Match": source_tag})
    compare(args, first_query, 304, {"If-None-Match": gzip_tag})
    compare(args, first_query, 304, {"If-None-Match": source_tag, "Accept-Encoding": "gzip"})
    compare(args, first_query, 304, {"If-Modified-Since": source_date + "; length=42"})
    compare(args, first_query, 200, {"If-None-Match": '"different"'})
    compare(args, first_query, 200, method="HEAD")

    # 待测服务均保持运行，使用更新后的时间和正文验证失效而非首次生成。
    # PHP 使用源文件与产物时间先后判断缓存。显式更新时间可跨过其秒级精度。
    updated_mtime = int(time.time()) + 2
    replacement = root / "replacement.js"
    put(replacement, "globalThis.__fixtures = [7];", stamp=updated_mtime)
    replacement.replace(first)
    expected_date = formatdate(updated_mtime, usegmt=True)
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        baseline = fetch(args.php, first_query, {"If-None-Match": source_tag})
        if baseline[1].get("last-modified") == expected_date:
            break
        time.sleep(0.02)
    for response in compare(args, first_query, 200, {"If-None-Match": source_tag}):
        assert b"[7]" in response[2] and b"[1]" not in response[2], response[2]
        assert response[1]["etag"] != source_tag, response[1]


def test_css(args, section, root):
    put(root / "theme/base.css", '@import "child.css";\n.alpha { background-image: url("../img/logo.png"); }')
    put(root / "theme/other.min.css", ".omega { background-image: url(../img/card.svg); }\n")
    put(root / "theme/child.css", ".child { color: red; }\n")
    put(root / "img/logo.png", "placeholder")
    put(root / "img/card.svg", "<svg/>")
    first_query = f"?f={section}/theme/base.css"
    combined_query = f"?b={section}/theme&f=base.css,other.min.css"
    for response in compare(args, first_query, 200):
        css = response[2].decode()
        assert response[1]["content-type"] == "text/css; charset=utf-8"
        assert re.search(r"@import\s+(?:url\()?[\"']?/" + section + r"/theme/child\.css", css), css
        assert f"/{section}/img/logo.png" in css, css
    for response in compare(args, combined_query, 200):
        css = response[2].decode()
        assert f"/{section}/img/card.svg" in css, css
        assert ".alpha" in css and ".omega" in css and css.index(".alpha") < css.index(".omega"), css


def test_errors(args, section):
    root_response = compare(args, "", 302)
    assert root_response[0][1]["location"] == "/"
    compare(args, "?f=", 400)
    compare(args, "?g=__missing_group__", 400)
    compare(args, f"?f={section}/a.js,{section}/a.js", 400)
    compare(args, f"?f={section}/a.js,{section}/theme/base.css", 400)
    compare(args, f"?f={section}/not-found.js", 400)
    compare(args, f"?b={section}&f=a.js,not-found.js,not-found-2.js", 400)
    for response in compare(args, f"?f={section}/not-found.js,{section}/a.js", 200):
        assert b"at least one missing file" in response[2] and b"[7]" in response[2], response[2]


def test_php_api(args, section):
    if not args.php_cli:
        return
    code = r"""
    $_SERVER['DOCUMENT_ROOT'] = $argv[1];
    $_SERVER['REQUEST_TIME'] = time();
    $_SERVER['REQUEST_URI'] = '/';
    require $argv[2] . '/utils.php';
    $path = '//' . $argv[3] . '/a.js';
    $uri = Minify_getUri([$path], ['rewriteWorks' => false]);
    $mtime = Minify_mtime([$path]);
    $content = (require $argv[2] . '/bootstrap.php')->minify->combine([$path]);
    if (!str_contains($uri, '/min/?f=') || !str_contains($uri, '&amp;' . $mtime) ||
            $mtime !== filemtime($argv[1] . '/' . $argv[3] . '/a.js') ||
            !str_contains($content, '[7]')) {
        throw new RuntimeException('PHP 调用兼容验证失败。');
    }
    """
    repo = str(Path(__file__).resolve().parents[2] / "php")
    subprocess.run([args.php_cli, "-r", code, str(args.root), repo, section], check=True, timeout=10)
    print("通过 PHP Minify_getUri、Minify_mtime 和 Minify::combine")


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--php", required=True, help="基线 PHP 服务 URL，以 /min/ 结尾")
    parser.add_argument("--rust", required=True, help="待测 Rust 服务 URL，以 /min/ 结尾")
    parser.add_argument("--root", required=True, type=Path, help="服务共用的隔离资源根目录")
    parser.add_argument("--node-cli", help="提供 Node 可执行文件时运行 JS 语义断言")
    parser.add_argument("--php-cli", help="提供 PHP 可执行文件时运行 Composer API 断言")
    args = parser.parse_args()
    for endpoint in (args.php, args.rust):
        url = urlsplit(endpoint)
        if url.scheme not in ("http", "https") or not url.hostname or not url.path.endswith("/min/") \
                or url.query or url.fragment:
            parser.error("两个服务 URL 必须以 /min/ 结尾且不包含查询或片段。")
    args.root = args.root.resolve(strict=True)
    return args


def main():
    args = parse_args()
    with tempfile.TemporaryDirectory(prefix="minify-contract-", dir=args.root) as directory:
        fixture_dir = Path(directory)
        fixture_dir.chmod(0o755)
        section = quote(fixture_dir.name)
        test_javascript(args, section, fixture_dir)
        test_css(args, section, fixture_dir)
        test_errors(args, section)
        test_php_api(args, section)


if __name__ == "__main__":
    main()
