> 存档：本文件记录 2026-12-12 Linux ARM64 环境的原始数据与复测步骤，其中 `rust/compat` 等路径已迁至 `php/compat`。当前统一对比见 [性能报告](../performance.md)。

# PHP、Rust 和 C++ 合并压缩对比

2026-12-12，在同一个 Linux ARM64 容器内测试。PHP 8.4.28 运行本仓库 Minify 4.0.2，Rust 1.98.0 使用 release，C++20 使用 GCC 12.2、CMake Release 和 zlib 1.2.13。Rust 与 C++ 均未配置 PHP 回退。服务读取容器本地同一组文件，操作系统页缓存已预热。JS 共 3 个文件、107,681 字节，CSS 共 2 个文件、29,744 字节。

这批样本中，C++ 冷生成耗时最短，Rust 的 gzip 包最小。仅变更数字版本号时，三者的 HTTP 中位耗时都在 0.14～0.16 毫秒。若线上绝大多数请求都命中已有产物，单靠替换语言能节省的时间有限。

## 读取、合并和压缩

每项预热 10 次，测量 200 次。单位为毫秒，除最后一列外均取中位数。完整生成每轮单独计时，包含读取、合并、代码压缩和 gzip 9。三个实现都在进程内循环，不含启动、HTTP 和持久化缓存。

| 资源 | 实现 | 读取 | 纯拼接 | 代码压缩 | gzip 9 | 完整生成 | 完整 P95 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| JS | PHP | 0.015020 | 0.002250 | 18.778750 | 1.297875 | 20.104062 | 20.777 |
| JS | Rust | 0.008500 | 0.002250 | 1.034146 | 0.667708 | 1.714479 | 1.850 |
| JS | C++ | 0.007333 | 0.002208 | 0.367521 | 1.082792 | 1.461208 | 1.751 |
| CSS | PHP | 0.007541 | 0.000791 | 1.311041 | 0.203813 | 1.530979 | 2.064 |
| CSS | Rust | 0.004125 | 0.000709 | 0.481542 | 0.108563 | 0.595417 | 0.618 |
| CSS | C++ | 0.003625 | 0.000666 | 0.139792 | 0.161521 | 0.306250 | 0.449 |

JS 先用换行加分号拼接，再交给 PHP JSMin、Rust Oxc 或 C++ 词法压缩器。CSS 逐文件改写相对地址并压缩，代码压缩列还包含最终拼接和导入处理。纯 CSS 拼接在完整计时结束后另测。每列独立取中位数，列相加可能和完整生成不同。

C++ 的 JS 代码压缩耗时比 Rust 少 64.5%，但 gzip 耗时更长，完整生成只减少 14.8%。CSS 代码压缩耗时比 Rust 少 71.0%，完整生成减少 48.6%。这次测量使用本项目新实现的压缩器。算法、输出形式和依赖库都会影响结果，无法据此推断语言之间固定的性能差距。

| 资源 | PHP 压缩后 / gzip 字节 | Rust 压缩后 / gzip 字节 | C++ 压缩后 / gzip 字节 |
| --- | ---: | ---: | ---: |
| JS | 60,301 / 18,123 | 59,354 / 17,866 | 60,355 / 18,155 |
| CSS | 21,287 / 3,465 | 21,291 / 3,461 | 22,032 / 3,537 |

在该 JS 样本上，C++ 结果通过 Node 语法检查，Acorn 去除源码位置和字面量原始拼写后，压缩前后的语法树一致。CSS 关闭 URL 改写时，用 Lightning CSS 对原文和 C++ 产物重新解析并打印，结果一致。路径改写另通过真实 HTTP 用例验证。这些检查只覆盖所测样本，不能保证任意业务文件或自定义运行时代码都等价。

## HTTP 延迟和资源

同一台机器轮换服务顺序，每次新建 TCP 连接，请求 gzip，计时到收到完整正文。每组预热 2 次，测量 100 次。冷请求使用新目录和带唯一标记的注释，确保源路径与内容都变化。热请求先生成一次，再仅修改数字版本号，同时检查正文摘要和一年缓存响应头。CSS 的资源路径受测试目录名称影响，体积与上表有少量差别。表内为中位数 / P95，单位毫秒。

| 请求 | PHP | Rust | C++ |
| --- | ---: | ---: | ---: |
| JS 冷生成 | 19.709 / 20.480 | 2.547 / 3.328 | 2.189 / 2.636 |
| CSS 冷生成 | 2.100 / 2.464 | 1.067 / 1.343 | 0.709 / 0.883 |
| JS 只改版本号 | 0.149 / 0.186 | 0.157 / 0.186 | 0.144 / 0.172 |
| CSS 只改版本号 | 0.142 / 0.178 | 0.147 / 0.177 | 0.153 / 0.168 |

| 实现 | 服务进程 CPU 累计 | 峰值 RSS |
| --- | ---: | ---: |
| PHP 内置服务器 | 2,320 ms | 28.73 MiB |
| Rust | 400 ms | 58.04 MiB |
| C++ | 310 ms | 30.28 MiB |

每个服务单独新建进程，包含预热和热包首次生成共 410 次请求。CPU 取 Linux `/proc/PID/stat` 的用户态与内核态时间差，RSS 取该服务进程启动以来的 `VmHWM`。Rust 和 C++ 均使用默认内存及文件缓存，PHP 使用原配置。此处没有统计压测客户端、编译器或兼容服务资源。数据代表本次顺序负载，不能直接换算为线上 PHP-FPM、Apache、多进程吞吐或容器内存。保留运行的 Compose 环境使用 Apache，另做了端口和接口回归。

## 复测

在独立测试环境从仓库根目录执行。需要 Composer 依赖、可写的 PHP 缓存目录、Python 3、Node 和[构建说明](../../cpp/docs/usage.md)中的工具链。将 `UPSTREAM` 指向 mrclay/minify 的 4.0.2 源码目录，提交 `1bc432697d321008ba0df1f05b80bdce8a366706`。也可以按下面的文件名放入自有样本。示例使用额外的本地端口，避免占用正在运行的 Compose 端口。

```sh
export SITE="$(mktemp -d)"
mkdir "$SITE/bench"
cp "$UPSTREAM/tests/_test_files/js/jquery-1.2.3.js" "$SITE/bench/js0.js"
cp "$UPSTREAM/builder/_index.js" "$SITE/bench/js1.js"
cp "$UPSTREAM/builder/bm.js" "$SITE/bench/js2.js"
cp "$UPSTREAM/tests/_test_files/css/issue62.css" "$SITE/bench/css0.css"
cp "$UPSTREAM/tests/_test_files/css/vladmirated.css" "$SITE/bench/css1.css"
cmake -S cpp -B cpp/build -DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=ON
cmake --build cpp/build --parallel 3
ctest --test-dir cpp/build --output-on-failure
cargo build --manifest-path rust/Cargo.toml --release --locked --bin minify-service --bench stages
RUST_STAGES="$(find rust/target/release/deps -type f -name 'stages-*' -perm -111 | head -1)"
php php/compat/export-config.php "$SITE" > "$SITE/config.json"
unset MINIFY_PHP_ORIGIN
php -S 127.0.0.1:18091 -t "$SITE" "$PWD/php/compat/router.php" > "$SITE/php.log" 2>&1 &
PHP_PID=$!
MINIFY_CONFIG="$SITE/config.json" MINIFY_LISTEN=127.0.0.1:18080 rust/target/release/minify-service &
RUST_PID=$!
MINIFY_CONFIG="$SITE/config.json" MINIFY_LISTEN=127.0.0.1:18082 cpp/build/minify-cpp &
CPP_PID=$!
python3 -B __tests__/cpp/benchmark.py \
  --php http://127.0.0.1:18091/min/ --rust http://127.0.0.1:18080/min/ \
  --cpp http://127.0.0.1:18082/min/ --root "$SITE" --files "$SITE/bench" \
  --rounds 100 --stages --stage-rounds 200 --rust-stages "$RUST_STAGES" \
  --cpp-stages cpp/build/cpp-stages --service-pids "$PHP_PID" "$RUST_PID" "$CPP_PID" \
  --output "$SITE/results.json"
python3 -B __tests__/rust/http_compare.py --php http://127.0.0.1:18091/min/ \
  --rust http://127.0.0.1:18082/min/ --root "$SITE" --node-cli node --php-cli php
python3 -B __tests__/rust/styles_http.py --rust http://127.0.0.1:18082/min/ --root "$SITE"
kill "$CPP_PID" "$RUST_PID" "$PHP_PID"
```

复用原有合同测试时，`--rust` 参数接受待测 C++ 地址。若服务不在同一 Linux PID 命名空间，去掉 `--service-pids` 和后面的三个 PID，仅比较耗时和体积。
