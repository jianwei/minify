# Minify 三语言功能契约结果

- 测试日期：2026-12-13，macOS ARM64 Docker 单容器环境。
- 判定：`NATIVE` 原生实现通过；`FALLBACK` 原生失败但兼容服务通过；`FAIL` 两者均失败；`N/A` 该实现不适用；`PHP-ONLY` 仅 PHP 提供，由独立脚本验证。
- 范围：56 项 HTTP 契约在 PHP 执行，57 项在 Rust/C++ 执行（含 1 项缩进 Sass 扩展）；6 项 PHP 独有功能由 `__tests__/rust/compat-php.php` 验证。
- 清单源：`__tests__/contract/features.json`。选择 JSON 是为了让执行器只依赖 Python 标准库。
- 复现：先启动 `deploy/compose.yaml`，再执行 `__tests__/contract/run_contract.py`，命令见根目录 README。
- 变体配置：仅合并、Builder 启用、静态生成启用分别使用独立配置实测，见文末。

---

# 契约矩阵

| 编号 | 名称 | 类别 | PHP | Rust | C++ | 说明 |
| --- | --- | --- | --- | --- | --- | --- |
| ROUTE-001 | 根入口无参数重定向到站点根 | 路由与参数 | PASS | NATIVE | NATIVE |  |
| ROUTE-002 | 显式 index.php 入口重定向 | 路由与参数 | PASS | NATIVE | NATIVE |  |
| ROUTE-003 | 无问号路径形式 f | 路由与参数 | PASS | NATIVE | NATIVE |  |
| ROUTE-004 | 无问号路径形式 b、f 与数字版本 | 路由与参数 | PASS | NATIVE | NATIVE |  |
| ROUTE-005 | 无问号路径形式分组 | 路由与参数 | PASS | NATIVE | NATIVE |  |
| ROUTE-006 | 未知路径返回 404 | 路由与参数 | PASS | NATIVE | NATIVE |  |
| ROUTE-007 | POST 请求沿用查询参数 | 路由与参数 | PASS | NATIVE | NATIVE |  |
| ROUTE-008 | HEAD 请求返回头部且无正文 | 路由与参数 | PASS | NATIVE | NATIVE |  |
| FILES-001 | 单个 JS 文件压缩 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-002 | 多个 JS 文件按顺序合并压缩 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-003 | CSS 相对地址按原文件位置改写 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-004 | 多个 CSS 文件按顺序合并 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-005 | b 参数指定资源基准目录 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-006 | b 参数含父目录时拒绝 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-007 | b 参数为空时拒绝 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-008 | b 参数含末尾斜杠时拒绝 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-009 | 重复文件参数拒绝 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-010 | 混合扩展名拒绝 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-011 | 文件参数含反斜杠拒绝 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-012 | 空文件参数拒绝 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-013 | 单个缺失文件返回 400 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-014 | 一个有效文件加一个缺失文件返回提示 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-015 | 数组形式文件参数拒绝 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-016 | 重复 f 参数采用最后一个 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-017 | 路径穿越请求拒绝 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-018 | 允许目录内的深层文件可访问 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-019 | JS 分组展开 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-020 | CSS 分组展开 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-021 | 未知分组返回 400 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-022 | 分组内缺失文件返回提示 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-023 | 已压缩 JS 文件跳过代码压缩 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-024 | 已压缩 CSS 文件跳过代码压缩 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-025 | UTF-8 内容保持完整 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-026 | LESS 编译 | 样式预处理 | PASS | NATIVE | NATIVE |  |
| FILES-027 | SCSS 编译 | 样式预处理 | PASS | NATIVE | NATIVE |  |
| FILES-028 | 缩进 Sass 编译 | 样式预处理 | N/A | NATIVE | NATIVE | PHP 4.0.2 控制器只识别 css、less、scss；缩进 Sass 是 Rust/C++ 扩展能力。 |
| HTTP-001 | JS 内容类型 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| HTTP-002 | CSS 内容类型 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| HTTP-003 | 字符集声明 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| HTTP-004 | 默认缓存时间 max-age=1800 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| HTTP-005 | 数字版本使用一年缓存 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| HTTP-006 | v 参数使用一年缓存 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| HTTP-007 | gzip 响应可解压且与原文一致 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| HTTP-008 | ETag 条件请求返回 304 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| HTTP-009 | Last-Modified 条件请求返回 304 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| DEBUG-001 | debug 参数保留行号和文件名 | 调试 | PASS | NATIVE | NATIVE |  |
| BUILDER-001 | Builder 默认关闭提示 | 静态与 Builder | PASS | NATIVE | NATIVE |  |
| BUILDER-002 | Builder 目录重定向 | 静态与 Builder | PASS | NATIVE | NATIVE |  |
| BUILDER-003 | Builder 静态资源可访问 | 静态与 Builder | PASS | NATIVE | NATIVE |  |
| STATIC-001 | 静态服务默认关闭提示 | 静态与 Builder | PASS | NATIVE | NATIVE |  |
| CACHE-001 | 并发相同请求结果一致 | 并发与缓存 | PASS | NATIVE | NATIVE |  |
| CACHE-002 | 热命中正文与首次一致 | 并发与缓存 | PASS | NATIVE | NATIVE |  |
| CACHE-003 | 仅改版本号复用相同正文 | 并发与缓存 | PASS | NATIVE | NATIVE |  |
| CACHE-004 | 文件内容变化后重新生成 | 并发与缓存 | PASS | NATIVE | NATIVE |  |
| FILES-029 | BOM 不出现在压缩结果中 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| FILES-030 | 符号链接按目标内容提供 | 文件选择与压缩 | PASS | NATIVE | NATIVE |  |
| HTTP-010 | x-gzip 请求返回 gzip 响应 | HTTP 语义 | PASS | NATIVE | NATIVE |  |
| PHP-001 | Minify_getUri 生成兼容 URI | PHP 独有 | PHP-ONLY | N/A | N/A | 由 __tests__/rust/compat-php.php 在 PHP 容器内验证。 |
| PHP-002 | Minify_mtime 返回源文件修改时间 | PHP 独有 | PHP-ONLY | N/A | N/A | 由 __tests__/rust/compat-php.php 在 PHP 容器内验证。 |
| PHP-003 | Minify::combine 直接合并压缩 | PHP 独有 | PHP-ONLY | N/A | N/A | 由 __tests__/rust/compat-php.php 在 PHP 容器内验证。 |
| PHP-004 | 自定义 PHP 配置与 factories 触发兼容模式 | PHP 独有 | PHP-ONLY | N/A | N/A | 由 __tests__/rust/compat-php.php 验证 compat_only 导出。 |
| PHP-005 | Builder 启用后的页面 | PHP 独有 | PHP-ONLY | N/A | N/A | 已实测：PHP 返回 200 Builder 页面；Rust/C++ 兼容实例经 PHP 回退返回 200。Builder 页面不写服务器文件。 |
| PHP-006 | 静态生成启用后的代际产物 | PHP 独有 | PHP-ONLY | N/A | N/A | 已实测：PHP 静态 URL 301 到代际目录并返回 200 产物；Rust/C++ 兼容实例经 PHP 回退返回 200。 |

## 汇总

| 实现 | 通过 | 回退 PHP | 失败 | 不适用 |
| --- | ---: | ---: | ---: | ---: |
| PHP | 56 | - | 0 | 1 |
| RUST | 57 | 0 | 0 | 6 |
| CPP | 57 | 0 | 0 | 6 |

PHP 独有、由独立脚本验证的功能：6 项。

---

## 变体：仅合并模式

| 编号 | 名称 | 类别 | PHP | Rust | C++ | 说明 |
| --- | --- | --- | --- | --- | --- | --- |
| CONCAT-001 | 仅合并模式保留注释和空白 | 压缩行为 | PASS | NATIVE | NATIVE |  |

## 汇总

| 实现 | 通过 | 回退 PHP | 失败 | 不适用 |
| --- | ---: | ---: | ---: | ---: |
| PHP | 1 | - | 0 | 0 |
| RUST | 1 | 0 | 0 | 0 |
| CPP | 1 | 0 | 0 | 0 |

---

## 变体：启用 Builder 与静态生成

| 编号 | 名称 | 类别 | PHP | Rust | C++ | 说明 |
| --- | --- | --- | --- | --- | --- | --- |
| OPT-001 | 启用 Builder 后返回 Builder 页面 | PHP 独有回退 | PASS | FALLBACK | FALLBACK |  |
| OPT-002 | 启用静态生成后返回代际重定向 | PHP 独有回退 | PASS | FALLBACK | FALLBACK |  |

## 汇总

| 实现 | 通过 | 回退 PHP | 失败 | 不适用 |
| --- | ---: | ---: | ---: | ---: |
| PHP | 2 | - | 0 | 0 |
| RUST | 0 | 2 | 0 | 0 |
| CPP | 0 | 2 | 0 | 0 |
