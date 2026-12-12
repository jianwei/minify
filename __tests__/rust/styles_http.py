#!/usr/bin/env python3
"""从同一文档根测试独立 Rust 服务的 LESS、SCSS 和 Sass 编译。"""

import argparse
from email.utils import formatdate
import gzip
from pathlib import Path
import re
import tempfile
import time
from urllib.parse import quote, urlsplit

from http_compare import fetch, put


ENTRY_MTIME = 1_700_000_000
IMPORT_MTIME = ENTRY_MTIME + 10
CHANGED_MTIME = IMPORT_MTIME + 990
COMPILED_RULE = re.compile(r"\.wrapper\s+\.entry\s*\{([^}]+)\}")
BACKGROUNDS = re.compile(r'background(?:-image)?\s*:\s*url\(\s*["\']?([^"\'\s)]+)')
STYLES = (
    (
        "less",
        "palette.less",
        "@gap: {gap}px;\n",
        '@import "palette.less";\n'
        '.wrapper { .entry { padding: @gap; background-image: url("../assets/tile.svg"); } }\n',
    ),
    (
        "scss",
        "_palette.scss",
        "$gap: {gap}px;\n",
        '@import "palette";\n'
        '.wrapper { .entry { padding: $gap; background-image: url("../assets/tile.svg"); } }\n',
    ),
    (
        "sass",
        "_palette.sass",
        "$gap: {gap}px\n",
        '@import "palette"\n'
        '.wrapper\n'
        '  .entry\n'
        '    padding: $gap\n'
        '    background-image: url("../assets/tile.svg")\n',
    ),
)


def check_rule(css, gap, asset):
    """检查编译所得选择器和声明，兼容不同 minifier 的空白与引号。"""
    rules = COMPILED_RULE.findall(css)
    assert len(rules) == 1, css
    declarations = rules[0]
    assert re.search(rf"(?:^|;)\s*padding\s*:\s*{gap}px\s*(?:;|$)", declarations), css
    assert BACKGROUNDS.findall(declarations) == [asset], css
    assert "@import" not in css, css


def require_css(response, target, gap, asset, mtime):
    status, headers, body = response
    assert status == 200, (target, status, body)
    assert headers["content-type"].split(";", 1)[0] == "text/css", (target, headers)
    assert headers["last-modified"] == formatdate(mtime, usegmt=True), (target, headers)
    assert headers["etag"], (target, headers)
    check_rule(body.decode("utf-8"), gap, asset)
    return headers, body


def test_compression(endpoint, target, headers, body):
    status, compressed_headers, compressed = fetch(endpoint, target, {"Accept-Encoding": "gzip"})
    assert status == 200, (target, status)
    assert compressed_headers["content-encoding"] == "gzip", (target, compressed_headers)
    assert compressed_headers["vary"] == "Accept-Encoding", (target, compressed_headers)
    assert compressed_headers["last-modified"] == headers["last-modified"], (target, compressed_headers)
    assert gzip.decompress(compressed) == body, (target, "gzip 解码与普通正文不同")


def test_conditional(endpoint, target, headers):
    for conditions in [
        {"If-None-Match": headers["etag"]},
        {"If-Modified-Since": headers["last-modified"]},
    ]:
        status, received, body = fetch(endpoint, target, conditions)
        assert status == 304 and not body, (target, conditions, status, body)
        assert received["last-modified"] == headers["last-modified"], (target, received)


def wait_for_dependency(endpoint, relative):
    """仅用于跨主机挂载。通过导入文件自身的时间确认同步，不对被测主样式重试。"""
    deadline = time.monotonic() + 3
    while True:
        status, headers, _ = fetch(endpoint, f"?f={quote(relative)}", method="HEAD")
        modified = headers.get("last-modified")
        if status == 200 and modified == formatdate(CHANGED_MTIME, usegmt=True):
            return
        if time.monotonic() >= deadline:
            raise AssertionError((relative, "导入文件修改时间未同步", status, modified))
        time.sleep(0.01)


def test_style(endpoint, directory, extension, dependency, variable, entry, *, wait_for_mount):
    root = directory / extension
    style_dir = root / "theme"
    entry_path = style_dir / f"start.{extension}"
    import_path = style_dir / dependency
    put(entry_path, entry, ENTRY_MTIME)
    put(import_path, variable.format(gap=7), IMPORT_MTIME)
    put(root / "assets" / "tile.svg", '<svg xmlns="http://www.w3.org/2000/svg"/>', ENTRY_MTIME)
    target = f"f={quote(f'{directory.name}/{extension}/theme/{entry_path.name}')}"
    asset = f"/{directory.name}/{extension}/assets/tile.svg"
    headers, body = require_css(fetch(endpoint, f"?{target}"), target, 7, asset, IMPORT_MTIME)
    # 无问号路径与数字版本原样发往 Rust 服务。
    pretty = fetch(endpoint, f"{target}&123")
    pretty_headers, pretty_body = require_css(pretty, target, 7, asset, IMPORT_MTIME)
    assert pretty_body == body and pretty_headers["cache-control"] == "max-age=31536000", pretty_headers
    test_compression(endpoint, f"?{target}", headers, body)
    test_conditional(endpoint, f"?{target}", headers)

    replacement = import_path.with_name("new-import")
    put(replacement, variable.format(gap=13), CHANGED_MTIME)
    replacement.replace(import_path)
    if wait_for_mount:
        wait_for_dependency(endpoint, import_path.relative_to(directory.parent).as_posix())
    changed_request = fetch(
        endpoint,
        f"?{target}",
        {"If-None-Match": headers["etag"], "If-Modified-Since": headers["last-modified"]},
    )
    updated, updated_body = require_css(changed_request, target, 13, asset, CHANGED_MTIME)
    assert updated["etag"] != headers["etag"] and updated_body != body, (target, updated)
    test_conditional(endpoint, f"?{target}", updated)
    print(f"通过 .{extension} 变量、嵌套、导入更新、相对 URL、gzip 与旧路径请求")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rust", required=True, help="禁用 PHP 兼容源站的 Rust URL，以 /min/ 结尾")
    parser.add_argument("--root", required=True, type=Path, help="Rust 服务可读取的隔离文档根")
    parser.add_argument("--wait-for-mount", action="store_true", help="跨主机挂载时先确认导入文件已同步")
    args = parser.parse_args()
    endpoint = urlsplit(args.rust)
    if endpoint.scheme not in ("http", "https") or not endpoint.hostname or not endpoint.path.endswith("/min/") \
            or endpoint.query or endpoint.fragment:
        parser.error("Rust 服务 URL 必须以 /min/ 结尾且不包含查询或片段。")
    with tempfile.TemporaryDirectory(prefix="minify-styles-", dir=args.root) as work:
        directory = Path(work)
        directory.chmod(0o755)
        for style in STYLES:
            test_style(args.rust, directory, *style, wait_for_mount=args.wait_for_mount)


if __name__ == "__main__":
    main()
