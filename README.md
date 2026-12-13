# Minify：PHP、Rust 与 C++ 实现

本仓库以 [mrclay/minify](https://github.com/mrclay/minify) 4.0.2 的 PHP 实现为功能基准，同时提供 Rust 与 C++ 的独立 HTTP 服务。三种实现按语言分目录维护，使用同一份功能清单和三端契约测试验证兼容性。

## 目录结构

```
minify/
├── php/            # PHP 4.0.2 源码、配置、Builder、静态生成与兼容路由
├── rust/           # Rust HTTP 服务
├── cpp/            # C++20 HTTP 服务（复用 cpp/styles 的样式编译库）
├── deploy/         # 单容器镜像、Supervisor/Compose、Nginx 接入示例
├── __tests__/
│   ├── contract/   # 功能清单 features.json 与三端黑盒契约执行器
│   ├── fixtures/   # 契约站点与测试配置
│   ├── bench/      # HTTP 性能基准
│   ├── rust/       # Rust 单元与兼容回归
│   └── cpp/        # C++ 单元与协议回归
└── reports/        # 功能矩阵、性能报告、设计与历史存档
```

- `php/` 是功能基准，包含 Composer 库 API、Builder、静态生成和可选的 PHP 兼容服务。
- `rust/`、`cpp/` 原生处理 `f`、`b`、`g`、合并压缩、gzip、ETag/304、debug、LESS/SCSS/Sass、目录校验与缓存。
- C++ 通过 `cpp/styles` 复用样式编译能力，不依赖 Rust HTTP 服务。
- Builder 启用、静态生成启用、自定义 PHP 配置和 Composer 库 API 属于 PHP 独有能力；Rust/C++ 通过内部 PHP 兼容服务回退。

## 快速开始

只需要 Docker；镜像内会安装 Composer 依赖并编译 Rust、C++，最终由 Supervisor 在一个容器内启动所有服务。

```sh
export MINIFY_SITE=/path/to/webroot
docker compose -f deploy/compose.yaml up -d --build --wait
```

所有服务运行在同一个 `minify-all` 容器中，使用不同端口：

| 服务 | 地址 | 说明 |
| --- | --- | --- |
| PHP | http://127.0.0.1:8091/min/ | Apache + PHP 8.4 |
| Rust | http://127.0.0.1:8080/min/ | 兼容模式，可回退 PHP |
| Rust 原生 | http://127.0.0.1:8180/min/ | 不配置 PHP 回退，用于契约分类 |
| C++ | http://127.0.0.1:8082/min/ | 兼容模式，可回退 PHP |
| C++ 原生 | http://127.0.0.1:8182/min/ | 不配置 PHP 回退，用于契约分类 |

端口可用 `MINIFY_PHP_PORT`、`MINIFY_PORT`、`MINIFY_RUST_NATIVE_PORT`、`MINIFY_CPP_PORT`、`MINIFY_CPP_NATIVE_PORT` 调整。配置默认读取 `php/config.php` 与 `php/groupsConfig.php`，可用 `MINIFY_PHP_CONFIG`、`MINIFY_GROUPS` 指向其他文件。站点以只读方式挂载；PHP、Rust、C++ 在同一缓存卷下使用各自子目录。启用 Builder 或 `compat_only` 配置时，原生实例会退出，由兼容实例负责处理，这是预期行为。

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
  --rust-native http://127.0.0.1:8180 \
  --rust-compat http://127.0.0.1:8080 \
  --cpp-native http://127.0.0.1:8182 \
  --cpp-compat http://127.0.0.1:8082 \
  --output reports/features.json \
  --markdown reports/features.md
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

# 仅 Rust（原生 + 兼容）
python3 -I __tests__/contract/run_contract.py --site "$MINIFY_SITE" \
  --rust-native http://127.0.0.1:8180 --rust-compat http://127.0.0.1:8080

# 仅 C++（原生 + 兼容）
python3 -I __tests__/contract/run_contract.py --site "$MINIFY_SITE" \
  --cpp-native http://127.0.0.1:8182 --cpp-compat http://127.0.0.1:8082
```

判定含义：`NATIVE` 原生通过；`FALLBACK` 原生失败但兼容服务通过；`FAIL` 均失败；`N/A` 不适用；`PHP-ONLY` 由独立脚本验证。默认配置结果见 [reports/features.md](reports/features.md)；仅合并模式见 [reports/features-concat.md](reports/features-concat.md)；启用 Builder 与静态生成后的回退见 [reports/features-options.md](reports/features-options.md)。

## 性能测试

```sh
python3 -I __tests__/bench/bench_http.py \
  --site "$MINIFY_SITE" \
  --php http://127.0.0.1:8091 \
  --rust http://127.0.0.1:8180 \
  --cpp http://127.0.0.1:8182 \
  --container minify-minify-all-1 \
  --rounds 30 --warmup 3 --concurrency 32 \
  --output reports/performance.json \
  --markdown reports/performance.md
```

单容器模式下三端共享容器 CPU 与内存，基准不按服务拆分 cgroup 资源，`performance.md` 不包含资源表。

2026-12-13 在 macOS ARM64 Docker 环境的结果摘要（中位毫秒）：

| 资源 | PHP 冷生成 | Rust 冷生成 | C++ 冷生成 | 热命中 |
| --- | ---: | ---: | ---: | ---: |
| JS（3 文件，约 108 KiB） | 32.321 | 4.183 | 3.658 | 三者约 1.21～1.56 ms |
| CSS（2 文件，约 32 KiB） | 4.133 | 2.523 | 1.623 | 三者约 0.93～1.13 ms |

Rust/C++ 的 JS 冷生成约为 PHP 的 0.13/0.11，CSS 冷生成约为 0.61/0.39。热命中和仅改版本号时三端接近。C++ 监听 backlog 已调整为 1024，避免并发建连触发 SYN 重传。完整数据、并发、CPU、峰值内存和复测说明见 [reports/performance.md](reports/performance.md)。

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
- [可选能力回退契约](reports/features-options.md)
- [性能报告](reports/performance.md)
- [Rust 使用指南](rust/docs/usage.md)
- [PHP 兼容服务](rust/docs/compat.md)
- [C++ 使用指南](cpp/docs/usage.md)
- [历史性能数据](reports/history/)

## 许可

PHP 源码沿用上游 BSD-3-Clause，见 [LICENSE.txt](LICENSE.txt)。
