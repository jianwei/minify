# Minify：PHP、Rust 与 C++ 实现

本仓库以 [mrclay/minify](https://github.com/mrclay/minify) 4.0.2 的 PHP 实现为功能基准，同时提供 Rust 与 C++ 的独立 HTTP 服务。三种实现按语言分目录维护，使用同一份功能清单和三端契约测试验证兼容性。

## 目录结构

```
minify/
├── php/            # PHP 4.0.2 源码、配置、Builder、静态生成与请求路由
├── rust/           # Rust HTTP 服务
├── cpp/            # C++20 HTTP 服务（复用 cpp/styles 的样式编译库）
├── deploy/         # 单容器镜像、Supervisor/Compose、Nginx 接入示例
├── __tests__/
│   ├── contract/   # 功能清单 features.json 与三端黑盒契约执行器
│   ├── shared-cache/ # 跨语言共享缓存验证
│   ├── fixtures/   # 契约站点与测试配置
│   ├── bench/      # HTTP 性能基准
│   ├── rust/       # Rust 单元与回归测试
│   └── cpp/        # C++ 单元与协议回归
└── reports/        # 功能矩阵、性能报告、设计与历史存档
```

- `php/` 是功能基准，包含 Composer 库 API、Builder、静态生成，使用 Nginx + PHP-FPM。
- `rust/`、`cpp/` 原生处理 `f`、`b`、`g`、合并压缩、gzip、ETag/304、debug、LESS/SCSS/Sass、目录校验与缓存。
- C++ 通过 `cpp/styles` 复用样式编译能力，不依赖 Rust HTTP 服务。
- PHP、Rust、C++ 共享 `/opt/tuniu/minify_cache/shared/shared-v1` 产物缓存，切换语言时可直接复用已生成的明文和 gzip 产物。缓存键使用秒级 `stat` 元数据；同一秒内等长改写或修改导入文件时，发布方应更新 mtime 或 URL 版本号。
- Builder 启用、静态生成启用、自定义 PHP 配置和 Composer 库 API 属于 PHP 独有能力；本次部署不包含回退，Rust/C++ 不处理这些配置。

## 快速开始

只需要 Docker；镜像内会安装 Composer 依赖并编译 Rust、C++，最终由 Supervisor 在一个容器内启动所有服务。

```sh
export MINIFY_SITE=/path/to/webroot
docker compose -f deploy/compose.yaml up -d --build --wait
```

所有服务运行在同一个 `minify-all` 容器中，使用不同端口：

| 服务 | 地址 | 说明 |
| --- | --- | --- |
| PHP | http://127.0.0.1:8091/min/ | Nginx + PHP-FPM 8.4 |
| Rust | http://127.0.0.1:8080/min/ | Rust 原生服务 |
| C++ | http://127.0.0.1:8082/min/ | C++ 原生服务 |

端口可用 `MINIFY_PHP_PORT`、`MINIFY_PORT`、`MINIFY_CPP_PORT` 调整。配置默认读取 `php/config.php` 与 `php/groupsConfig.php`，可用 `MINIFY_PHP_CONFIG`、`MINIFY_GROUPS` 指向其他文件。站点以只读方式挂载；PHP、Rust、C++ 在同一缓存卷下共享产物缓存，测试用 `mutable` 卷只用于写入缓存失效用例。启用 Builder 或 `compat_only` 配置仅适用于 PHP，Rust/C++ 会因缺少回退而退出。

## 功能契约测试

仓库内 fixtures 站点自带 JS、CSS、LESS、SCSS、Sass、分组和异常路径用例：

```sh
export MINIFY_SITE="$PWD/__tests__/fixtures/site"
export MINIFY_PHP_CONFIG="$PWD/__tests__/fixtures/config.php"
export MINIFY_GROUPS="$PWD/__tests__/fixtures/groupsConfig.php"
docker compose -f deploy/compose.yaml up -d --build --wait

python3 -I __tests__/contract/run_contract.py \
  --site "$MINIFY_SITE" \
  --php http://127.0.0.1:8091 \
  --rust http://127.0.0.1:8080 \
  --cpp http://127.0.0.1:8082 \
  --container minify-minify-all-1 \
  --output reports/features.json \
  --markdown reports/features.md
```

跨语言共享缓存验证：

```sh
python3 -I __tests__/shared-cache/run_shared.py \
  --php http://127.0.0.1:8091 \
  --rust http://127.0.0.1:8080 \
  --cpp http://127.0.0.1:8082 \
  --container minify-minify-all-1
```

PHP 独有能力的回归，包括 `Minify_getUri`、`Minify_mtime`、`Minify::combine` 和 `compat_only` 导出：

```sh
docker compose -f deploy/compose.yaml cp __tests__/rust/compat-php.php minify-all:/tmp/compat-php.php
docker compose -f deploy/compose.yaml exec -T -e MINIFY_PHP_ROOT=/app minify-all php /tmp/compat-php.php
```

只测单个实现时，只传对应的地址即可。例如：

```sh
# 仅 PHP
python3 -I __tests__/contract/run_contract.py --site "$MINIFY_SITE" --php http://127.0.0.1:8091

# 仅 Rust
python3 -I __tests__/contract/run_contract.py --site "$MINIFY_SITE" \
  --rust http://127.0.0.1:8080

# 仅 C++
python3 -I __tests__/contract/run_contract.py --site "$MINIFY_SITE" \
  --cpp http://127.0.0.1:8082
```

判定含义：`NATIVE` 原生通过；`FAIL` 失败；`N/A` 不适用；`PHP-ONLY` 由独立脚本验证。本次部署不包含回退。默认配置结果见 [reports/features.md](reports/features.md)；仅合并模式见 [reports/features-concat.md](reports/features-concat.md)；仅 PHP 支持的 Builder/静态生成见 [reports/features-options.md](reports/features-options.md)。

## 性能测试

```sh
python3 -I __tests__/bench/bench_http.py \
  --site "$MINIFY_SITE" \
  --php http://127.0.0.1:8091 \
  --rust http://127.0.0.1:8080 \
  --cpp http://127.0.0.1:8082 \
  --container minify-minify-all-1 \
  --rounds 30 --warmup 3 --concurrency 32 \
  --output reports/performance.json \
  --markdown reports/performance.md
```

单容器模式下三端共享容器 CPU 与内存，基准不按服务拆分 cgroup 资源，`performance.md` 不包含资源表。

2026-12-13 在 macOS ARM64 Docker 环境的结果摘要（中位毫秒）：

| 资源 | PHP 冷生成 | Rust 冷生成 | C++ 冷生成 | 热命中 |
| --- | ---: | ---: | ---: | ---: |
| JS（3 文件，约 108 KiB） | 30.666 | 3.956 | 3.677 | 三者约 1.14～1.60 ms |
| CSS（2 文件，约 32 KiB） | 4.075 | 2.485 | 1.736 | 三者约 1.01～1.25 ms |

Rust/C++ 的 JS 冷生成约为 PHP 的 0.13/0.12，CSS 冷生成约为 0.61/0.43。热命中和仅改版本号时三端接近。C++ 监听 backlog 已调整为 1024，避免并发建连触发 SYN 重传。

共享缓存开启后，单端 JS 冷生成 PHP/Rust/C++ 为 32.214/4.152/3.639 毫秒，热命中为 1.333/1.120/1.338 毫秒；PHP 生成后切换 Rust/C++ 的共享命中约 0.85 毫秒。详见 [共享缓存性能验证](reports/performance-shared.md)；阶段耗时、CPU 与内存见 [重新部署验证](reports/performance-stage.md)。

## 单独构建与测试

- 单容器：`docker build -f deploy/Dockerfile -t minify-all .`
- PHP：`docker build -f php/Dockerfile -t minify-php php`
- Rust：`docker build -f rust/Dockerfile -t minify-rust rust`
- C++：`docker build -f cpp/Dockerfile -t minify-cpp .`
- Rust 单元：`cargo test --manifest-path rust/Cargo.toml --release --locked`
- C++ 单元：`cmake -S cpp -B cpp/build -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=ON && cmake --build cpp/build --parallel 3 && ctest --test-dir cpp/build --output-on-failure`

本机需要 PHP 8.1+ 与 Composer、Rust 1.98、支持 C++20 的编译器、CMake 3.20+、OpenSSL Crypto、zlib、nlohmann-json 和 Python 3。

## 文档

- [三语言拆分与测试设计](reports/design.md)
- [功能契约矩阵](reports/features.md)
- [仅合并模式契约](reports/features-concat.md)
- [仅 PHP 可选能力契约](reports/features-options.md)
- [性能报告](reports/performance.md)
- [共享缓存性能验证](reports/performance-shared.md)
- [阶段耗时、CPU 与内存](reports/performance-stage.md)
- [Rust 使用指南](rust/docs/usage.md)
- [C++ 使用指南](cpp/docs/usage.md)
- [历史性能数据](reports/history/)

## 许可

PHP 源码沿用上游 BSD-3-Clause，见 [LICENSE.txt](LICENSE.txt)。
