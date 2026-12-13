# Rust Minify 使用指南

Rust 工程放在 `rust/`。只复制该目录即可构建独立 HTTP 服务。完整兼容模式还需 `php/` 下的 PHP 4.0.2、原业务配置和资源目录。以下命令从仓库根目录执行。另见[兼容服务](compat.md)、[性能对比和复测](../../reports/performance.md)及[设计记录](rust-design.md)。

## 接入原站点

现有页面的地址和参数无需改动。把 [Nginx 配置片段](../../deploy/nginx.conf) 中的两条 location 合并进现有 server，保持 `proxy_pass` 后不带 URI，不额外解码或重排参数。示例监听主机回环端口 8080。Nginx 也在容器时，将地址换成同一网络上的 `http://minify-rust:8080`。保持原始 Host 和 Accept-Encoding，避免再次压缩已编码的响应。

| 现有用法 | 处理方式 |
| --- | --- |
| `/min/?f=js/a.js` | 单个普通文件也压缩，匹配 `.min.*` 或 `-min.*` 的文件跳过代码压缩 |
| `/min/?b=js&f=a.js,b.js&12345` | 保持次序合并，版本号影响 HTTP 缓存，不参与生成缓存键 |
| `/min/f=css/base.css,css/main.css&v=2` | 支持无问号路径，分别按原文件位置改写 CSS 地址 |
| `/min/index.php?g=common` | 按照导出的分组定义展开，启用 groups_only 时仅允许分组 |
| `/min/?f=theme/main.less`、`.scss`、`.sass` | 先编译成 CSS，保留原文件目录用于地址重写，再合并和 gzip |
| `/min/static/…`、`/min/builder/` | 延续原静态代际 URL 和 Builder 开关。默认关闭，新静态产物使用代际目录下的 `.rust` |
| `Minify_getUri`、`Minify_mtime`、`Minify::combine` 等 PHP 调用 | 继续使用原 PHP 库。原有业务代码不需要改为 HTTP 调用 |

直接使用 `f=` 列出多个文件时，扩展名须一致。分组可包含多种样式源。原配置默认关闭调试，开启后支持 `&debug` 和 `minifyDebug` Cookie。调试请求跳过生成缓存，保留行号和文件名，省略主机绝对路径。

## 完整兼容模式

`MINIFY_SITE` 指向原站点的文档根，里面应当能找到 URL 对应的资源。保持只读挂载，资源由可信发布系统管理。Builder 启用时确保站点的 `min/builder/` 下也有原脚本，以便页面用 `?f=min/builder/_index.js` 加载资源。Compose 默认读取 `php/config.php` 与 `php/groupsConfig.php`。如果线上使用独立的配置文件，另设 `MINIFY_PHP_CONFIG` 与 `MINIFY_GROUPS` 为这两个文件在宿主机上的绝对路径。自定义 PHP 类、其他目录映射和符号链接目标需在相应容器内提供。

```sh
export MINIFY_SITE=/path/to/webroot
docker compose -f deploy/compose.yaml up -d --build --wait minify-rust
docker compose -f deploy/compose.yaml ps
```

Compose 启动内部 PHP 兼容服务，导出 JSON 后启动 Rust，默认只发布 `127.0.0.1:8080`。`MINIFY_PORT` 可调整宿主机端口。修改配置或分组后用 `docker compose -f deploy/compose.yaml up -d --build --force-recreate --wait minify-rust` 重新导出并重启。仅修改 JS、CSS、LESS、Sass 文件无需重启。

- PHP 继续处理已启用的 Builder、PHP 回调、依赖 PHP 的特殊配置，以及 Rust 无法安全转换的部分旧脚本和旧 LESS 语法。原生支持普通 LESS、SCSS、缩进 Sass 及本地静态导入，检查导入文件的路径和变更。LESS 变量导入、data-uri 和 image-* 等需可信 PHP 回退，插件和明确越界的访问拒绝处理。`.sass` 是额外支持的原生扩展，原 PHP 控制器只识别 `.scss` 与 `.less`。
- Compose 的 `static` 卷由两端共享，空卷不会自动包含线上旧产物。上线前将现有静态目录中的数字代际子目录完整导入卷，保留读写权限。旧 PHP 文件缓存与 Rust 生成缓存分开。不要随意移除持久卷。
- 切换前用真实 URL 清单并行验证脚本执行、样式引用、缓存、特殊分组和身份认证。保留旧 PHP 服务，出现差异时将原代理规则切回，外部 URL 无需修改。只切流量，不清空缓存卷。

## 独立运行

Linux 和 macOS 使用 Rust 1.98 及以上。Docker 镜像非 root 用户为 33，需保证文件可读。直接运行不加载 PHP 文件，除非显式配置兼容后端。默认配置对应本项目出厂设置，已启用 Builder 或动态配置必须设置 PHP 源站。

```sh
cargo build --release --locked --manifest-path rust/Cargo.toml
MINIFY_DOC_ROOT=/path/to/webroot MINIFY_CACHE_DIR=/tmp/minify-cache \
  MINIFY_LISTEN=127.0.0.1:8080 rust/target/release/minify-service
```

也可执行 `docker build -t minify-rust rust`。独立镜像的入口为 `/usr/local/bin/minify-service`。

```sh
docker run --rm -p 127.0.0.1:8080:8080 \
  -v "$MINIFY_SITE:/var/www/html:ro" \
  -v minify-rust-cache:/opt/tuniu/minify_cache minify-rust
```

`MINIFY_CONFIG` 可指向[导出配置](compat.md)或手写 JSON。`MINIFY_LISTEN`、`MINIFY_DOC_ROOT`、`MINIFY_CACHE_DIR` 和 `MINIFY_PHP_ORIGIN` 优先于文件。配置项见 [Config](../src/config.rs)。示例中 `//` 表示文档根。

```json
{
  "doc_root": "/var/www/html",
  "allow_dirs": ["//"],
  "groups": {"common": ["//js/a.js", "//js/b.js"]},
  "workers": 4,
  "memory_mib": 64,
  "disk_mib": 1024,
  "encode_level": 9
}
```

## 缓存和容量

- 按源文件设备、inode、长度、纳秒修改时间和状态变化时间复用内容摘要。内容、逻辑路径、引用目录、顺序、缺失标记与输出选项共同决定产物。只变版本或内容相同的重新发布可复用产物。修改任意成员会重新生成受影响的组合。相同组合的并发请求共享一次生成，gzip 按需生成。
- HTTP ETag 延续 4.0.2 的秒级修改时间规则。保留相同修改时间或同秒发布时，即使服务器能检测内容变化，旧客户端带相同条件头仍可能收到 304。发布需确保修改时间可区分，必要时变更对外版本。Sass 和 LESS 会检查导入项。
- 默认 `workers` 为可用 CPU 并行度。`memory_mib` 是缓存权重预算的 MiB 数，默认 64，产物占四分之三，预处理结果占四分之一。另有最多 16384 个文件摘要。内存预算不包括源文件、解析树、网络缓冲等，不能当作总 RSS 限制。大文件场景请结合实际机器限制并发。
- `disk_mib` 默认 1024，设 0 禁用生成磁盘缓存。仅管理 `cache_dir/rust-v1` 下的自身文件，原子发布并校验内容，满额按生成时间批量淘汰。盘不可写或损坏时允许重新计算。静态 URL 代际目录单独管理。
- 线上 PHP FPM、代理、共享卷与实际流量尚需自行部署环境的对照验证。验收目标是兼容现有功能，压缩后的文本、gzip 字节和个别 Web 服务器生成的静态头可能有差异。
