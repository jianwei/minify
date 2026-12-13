> 存档：本文件记录 2026-12-12 Linux ARM64 环境的原始数据与复测步骤，其中 `rust/compat` 等路径已迁至 `php/compat`。当前统一对比见 [性能报告](../performance.md)。

# JS 和 CSS 合并压缩实测

2026-12-12，Linux ARM64 容器，PHP CLI 8.4.28 运行 Minify 4.0.2，Rust 1.98.0 的 release 构建，Rust 关闭 PHP 回退。两边读取同一容器本地文件，操作系统页缓存预热。JS 共 3 个文件、107681 字节，CSS 共 2 个文件、29744 字节。没有对生产流量、PHP-FPM、多机吞吐或内存占用做推断。

## 计算阶段

每种资源预热 10 次后测量 200 次，时间单位为毫秒。耗时比取 PHP 中位数除以 Rust 中位数，超过 1 表示 Rust 耗时较短。

| 资源 | 阶段 | PHP 中位 | Rust 中位 | PHP P95 | Rust P95 | 耗时比 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| JS | 读取 | 0.016792 | 0.008709 | 0.073959 | 0.014500 | 1.93 |
| JS | 纯拼接 | 0.002270 | 0.002250 | 0.003334 | 0.002542 | 1.01 |
| JS | 代码压缩 | 18.752375 | 1.051375 | 19.704250 | 1.102250 | 17.84 |
| JS | gzip 9 | 1.263750 | 0.627542 | 1.426875 | 0.687333 | 2.01 |
| JS | **完整生成** | **20.035375** | **1.691604** | 21.137750 | 1.785500 | **11.84** |
| CSS | 读取 | 0.006500 | 0.004292 | 0.022959 | 0.010125 | 1.51 |
| CSS | 纯拼接 | 0.000667 | 0.000708 | 0.001125 | 0.000875 | 0.94 |
| CSS | 代码压缩 | 1.232584 | 0.479271 | 1.445750 | 0.536375 | 2.57 |
| CSS | gzip 9 | 0.184229 | 0.107750 | 0.259334 | 0.128750 | 1.71 |
| CSS | **完整生成** | **1.421479** | **0.591250** | 1.737792 | 0.669250 | **2.40** |

- JS 按原分隔符拼接后交给 JSMin 或 Oxc。Rust 对原本没有模板字符串的脚本检查生成语法，保证普通字符串不会被改成旧浏览器无法解析的反引号模板。这里的数值包含该检查。
- CSS 代码压缩含按原文件位置重写地址、逐文件压缩、拼接与导入处理。CSS 纯拼接独立计时，不重复加入完整生成。纯拼接差异在微秒或亚微秒量级，容易受测量噪声影响。
- 完整生成从读文件到完成一次 gzip，未计入 URL 解析、产物缓存与网络。每轮独立计总耗时，分位数不可相加。PHP 读取阶段含源对象和 BOM 处理，Rust 在转换时处理 BOM 和 UTF-8。gzip 分别对各自的压缩产物使用 PHP zlib 和 Rust zlib-rs，级别均为 9。结果反映本项目的组合实现。
- 代码压缩后的 JS 为 PHP 60301、Rust 59354 字节，gzip 后分别为 18123、17866 字节。CSS 为 PHP 21287、Rust 21291 字节，gzip 后分别为 3465、3461 字节。

## HTTP 请求

使用 PHP 内置 HTTP 服务和 Rust HTTP 服务，客户端在同一容器顺序交替请求，每次新建 TCP 连接，测到收到完整的 gzip 正文。每组预热 2 次再测 100 次。冷生成使用未命中的独立目录和轻量注释，版本号测试先生成同一组合，再逐次仅改变 URL 末尾的数字。磁盘缓存保持启用。

| 请求 | PHP 中位 ms | Rust 中位 ms | PHP P95 ms | Rust P95 ms | 耗时比 |
| --- | ---: | ---: | ---: | ---: | ---: |
| JS 冷生成 | 19.487 | 2.354 | 19.987 | 2.631 | 8.28 |
| CSS 冷生成 | 2.055 | 1.108 | 2.686 | 1.514 | 1.85 |
| JS 只改版本号 | 0.147 | 0.146 | 0.169 | 0.168 | 1.01 |
| CSS 只改版本号 | 0.174 | 0.162 | 0.248 | 0.214 | 1.07 |

热请求耗时接近。PHP 基线在这组只改数字版本号的请求中也很快，不能仅根据版本变化就断定 PHP 每次都在重新压缩。Rust 的额外收益包括相同内容重新发布时仍可复用，以及并发冷请求共享生成。CSS 完整 HTTP 冷请求本轮提速 1.85 倍，低于两倍目标。另做 32 路并发，JS 和 CSS 每组各 128 个不同版本，交替普通版和 gzip，均成功并且每组只新增两份磁盘产物。

## 复测

从项目根执行。准备好 Composer 依赖、Rust、PHP CLI、Python 3 和 Node。基准样本取自 mrclay/minify 4.0.2 的源码检出目录，提交 `1bc432697d321008ba0df1f05b80bdce8a366706`。将 `UPSTREAM` 指向该检出目录，或按相同命名准备自有样本。使用独立测试站点，避免污染生产缓存。

```sh
export SITE="$(mktemp -d)"
mkdir "$SITE/bench"
cp "$UPSTREAM/tests/_test_files/js/jquery-1.2.3.js" "$SITE/bench/js0.js"
cp "$UPSTREAM/builder/_index.js" "$SITE/bench/js1.js"
cp "$UPSTREAM/builder/bm.js" "$SITE/bench/js2.js"
cp "$UPSTREAM/tests/_test_files/css/issue62.css" "$SITE/bench/css0.css"
cp "$UPSTREAM/tests/_test_files/css/vladmirated.css" "$SITE/bench/css1.css"
python3 -B __tests__/rust/report.py "$SITE/bench" --rounds 200 --output "$SITE/stages.json"
cargo test --manifest-path rust/Cargo.toml --release --locked
cargo clippy --manifest-path rust/Cargo.toml --release --locked --all-targets -- -D warnings
php __tests__/rust/compat-php.php
```

使用同一 `SITE`，确保测试环境中 PHP 的缓存目录可写。分别启动两个服务。这里的 PHP 内置服务器只用于本地对照。

```sh
php -S 127.0.0.1:8091 -t "$SITE" "$PWD/php/compat/router.php"
```

```sh
php php/compat/export-config.php "$SITE" > "$SITE/minify.json"
MINIFY_LISTEN=127.0.0.1:8080 MINIFY_CONFIG="$SITE/minify.json" \
  cargo run --manifest-path rust/Cargo.toml --release --locked
```

在第三个终端使用相同的 `SITE` 绝对路径。两个服务都应使用当前仓库默认的功能开关，独立 Rust 测试不设置 `MINIFY_PHP_ORIGIN`。

```sh
PHP_URL=http://127.0.0.1:8091/min/
RUST_URL=http://127.0.0.1:8080/min/
python3 -B __tests__/rust/http_compare.py --root "$SITE" --php "$PHP_URL" --rust "$RUST_URL" --node-cli node --php-cli php
python3 -B __tests__/rust/styles_http.py --root "$SITE" --rust "$RUST_URL"
python3 -B __tests__/rust/benchmark.py --root "$SITE" --php "$PHP_URL" --rust "$RUST_URL" --files "$SITE/bench" --rounds 100
```

容器本地文件系统测试在原子替换依赖后立即请求主样式。若从 macOS 宿主机写入 Docker 挂载目录，可给 `styles_http.py` 追加 `--wait-for-mount`。该模式先通过依赖文件本身的 HEAD 确认修改时间已同步，随后对主样式只发一次更新请求。实测一次跨挂载更新约 1 ms 时仍返回旧 304，约 18 ms 后读取到新版本。此为单次观察，不能视为固定等待时间。

测试结束后在两端停止测试服务。更多部署和兼容限制见[使用指南](../../rust/docs/usage.md)。
