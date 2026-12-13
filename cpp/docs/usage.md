# Minify C++ 服务

C++20 服务接收原有 `/min/` 请求。PHP、Rust 目录保持独立，三方实测见[性能报告](../../reports/performance.md)。以下命令从仓库根目录执行。

## 启动三套本地服务

需要 Docker Compose 和包含现有 JS、CSS 等资源的站点根目录。`MINIFY_SITE` 用绝对路径。各容器只读挂载相同资源，独立保存动态缓存，共享 PHP 导出的配置及原有静态目录。默认只监听本机。

```sh
export MINIFY_SITE=/path/to/site
docker compose -f deploy/compose.yaml up -d --build
docker compose -f deploy/compose.yaml ps
```

| 服务 | 对外入口 | 修改本机端口的变量 |
| --- | --- | --- |
| C++ | http://127.0.0.1:8082/min/ | `MINIFY_CPP_PORT` |
| Rust | http://127.0.0.1:8080/min/ | `MINIFY_PORT` |
| PHP 4.0.2 | http://127.0.0.1:8091/min/ | `MINIFY_PHP_PORT` |

只启动 C++ 和它的 PHP 兼容服务，可在 `up -d --build` 后面加 `minify-cpp`。停止当前对照环境使用 `docker compose -f deploy/compose.yaml down`，保留缓存卷。若使用其他配置文件，设置 `MINIFY_PHP_CONFIG` 和 `MINIFY_GROUPS` 为宿主机绝对路径。配置变更后重新创建服务，让 PHP 重新导出 JSON，并让两个常驻进程重新载入。

生产接入时保留浏览器使用的原域名、路径和原始查询串，让现有反向代理将 `/min` 与 `/min/` 下的请求转发给 C++。不要丢弃重复参数、末尾数字版本号或重写路径中的百分号编码。未指定文件或分组时，默认配置会重定向到 `/`。可使用真实文件验证接口，下面示例使用性能报告的样本布局。

```sh
curl -i --compressed 'http://127.0.0.1:8082/min/?b=bench&f=js0.js,js1.js,js2.js&123'
curl -i --compressed 'http://127.0.0.1:8082/min/b=bench&f=css0.css,css1.css&456'
curl -I 'http://127.0.0.1:8082/min/index.php?f=bench/js2.js'
```

## 处理范围

- C++ 负责 HTTP 服务、`f`、`b`、`g`、资源目录和分组校验、单文件与多文件、免压缩匹配、仅合并模式、调试行号、JS 和 CSS 压缩、相对 URI 改写及 `@import` 处理。默认跳过 `.min.js`、`-min.css` 等已压缩文件的代码压缩。
- JS 压缩使用词法扫描，保留可能影响自动分号插入的换行。无法安全区分正则和除法时保留该组原文。CSS 按文件改写地址并保留规则及声明顺序。不同压缩器的空白、引号、注释和输出大小会不同。
- C++ 可执行文件静态链接 `cpp/styles`，复用 `rust/` 的 Sass、SCSS、LESS 编译器和导入校验，共享自定义免压缩正则语法及静态目录哈希算法。运行时不需要启动 Rust HTTP 服务。样式依赖先于条件请求检查。
- 动态请求支持 HEAD、gzip、x-gzip、ETag、Last-Modified 和 304。版本号参与响应缓存策略，动态产物键使用有序逻辑路径、内容 SHA-256、压缩配置、CSS 公开目录和缺失标志。仅改版本号会复用已有产物。最近一秒内变化的文件重新读入并计算摘要，降低同一文件系统时间刻度内等长改写的风险。HTTP 验证器仍遵循原有时间戳规则，发布内容变化时应更新修改时间或 URL 版本号。
- 同一进程内相同键的并发请求共享生成结果，原文产物与 gzip 版本分别缓存。默认内存产物预算 64 MiB，其中四分之一用于预处理样式。该预算不限制进程总 RSS。磁盘产物使用 `cache_dir/cpp-v1`，默认预算 1024 MiB。静态生成兼容已有 PHP 文件与 `.rust` 目录。默认关闭 Builder、调试和静态生成。
- 旧式 PHP 对象、回调、特殊配置、启用的 Builder 和部分不支持的语法交给原 PHP 运行时。动态 PHP 配置可设 `compat_only=true`。原 PHP Composer API 继续由 PHP 提供，详见[兼容服务](../../rust/docs/compat.md)。未配置兼容源站时，需该源站处理的请求会返回 502，启用 Builder 或 `compat_only` 会要求启动时配置源站。

## 构建和测试

验证平台为 Linux ARM64。需要支持 C++20 的编译器、CMake 3.20 以上、OpenSSL Crypto、zlib、nlohmann-json、Rust 和 Cargo。测试还需要 Python 3。构建会校验 cpp-httplib v0.28.0 的 SHA-256，并仅在构建副本中关闭自动 Range 处理和代理 URL 重编码。离线使用已下载的原版头文件目录可加 `-DHTTPLIB_INCLUDE_DIR=/path/to/include`。Docker 已使用多阶段构建，最终镜像用 UID 33 运行。

```sh
cmake -S cpp -B cpp/build -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=ON
cmake --build cpp/build --parallel 3
ctest --test-dir cpp/build --output-on-failure
```

独立运行时，`MINIFY_CONFIG` 指向与 Rust 相同格式的 JSON。`MINIFY_LISTEN`、`MINIFY_DOC_ROOT`、`MINIFY_CACHE_DIR` 和 `MINIFY_PHP_ORIGIN` 可覆盖对应配置。原 PHP 导出工具需要已安装的 Composer 依赖。测试时请使用临时资源根目录和可写缓存路径。

```sh
php php/compat/export-config.php "$MINIFY_SITE" > cpp/minify.local.json
MINIFY_CONFIG="$PWD/cpp/minify.local.json" MINIFY_LISTEN=127.0.0.1:8082 \
  MINIFY_CACHE_DIR="$MINIFY_SITE/.cache" cpp/build/minify-cpp
```

上例未设置 PHP 兼容源站，适合验证默认的独立处理路径。不要与占用同一端口的 Compose 实例同时运行。需要完整兼容服务时使用前述 Compose 配置。
