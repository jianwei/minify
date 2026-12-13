# 三语言拆分、契约测试与性能对比设计

日期：2026-12-13
状态：已实施并验证（2026-12-13）

## 理解摘要

1. 仓库按严格三目录重组：`php/`、`rust/`、`cpp/`。PHP 4.0.2 源码从根目录整体迁入 `php/`，根目录只保留跨语言资产。
2. 以 PHP 的 HTTP 对外行为作为功能基准，编写完整功能清单；Rust、C++ 用同一清单逐项验证。
3. 功能清单分 A、B 两类：A 类为三端原生支持的能力；B 类为 PHP 独有（Composer 库 API、自定义配置对象、Builder 写操作），Rust/C++ 不提供回退。
4. 新增统一黑盒契约套件，以 `features.json` 编号驱动，对三端输出 `NATIVE / FAIL / N/A` 矩阵。
5. `deploy/compose.yaml` 在本机 Docker 的单个容器中启动 PHP、Rust、C++，共享同一只读站点资源。
6. 在同一环境重跑性能，产出计算阶段、HTTP 冷/热、并发、CPU/峰值内存和产物体积的完整报告。
7. 保留现有提交历史，按阶段分批提交，最终推送到 `https://github.com/jianwei/minify.git` 的 `main` 分支（远端为空仓库）。

## 假设

- 功能基线为仓库内 Minify 4.0.2 与现有 `config.php`、`groupsConfig.php`，不引入上游新增特性。
- 本机没有 php、composer、cargo、cmake，所有构建、功能测试与性能数据均在 Linux Docker 容器内产生。
- 性能数据代表 macOS ARM64 + Docker 单容器环境，不代表线上多进程部署。
- 契约测试使用仓库内提交的小型 fixtures；大基准样本运行时生成，不入库。
- PHP 服务在镜像内安装 Composer 依赖，以单容器形态提供；不要求旧根目录路径兼容。
- 性能目标为可重复测量并给出结论，不承诺固定倍数 SLA；功能目标为清单项全部有明确结果，无静默跳过。
- 推送需要仓库 `jianwei/minify` 的写权限；若终端无法交互认证，停在推送前并给出命令。

## 非功能约束

- **安全**：站点资源只读挂载；对外端口仅绑定回环地址；保留目录穿越、符号链接与非法分组校验；不引入密钥或凭证入库。
- **可靠性**：Compose 健康检查；三端缓存卷隔离；测试可重复执行，失败可定位。
- **维护性**：功能清单单一事实源；契约执行器仅依赖 Python 标准库；文档与路径统一。
- **规模**：单机本地验证，并发测试沿用现有 32 路量级。

## 非目标

- 不实现真实外部服务器部署。
- 不引入上游 PHPUnit 测试套件。
- 不为 Rust/C++ 原生重写 Composer 库 API、任意自定义 PHP 配置或 Builder 写操作。
- 不增加 GitHub Actions CI（未提出需求）。

## 决策记录

| 决策 | 备选 | 结论与理由 |
| --- | --- | --- |
| 目录结构 | 保留 PHP 在根目录；三目录 + 兼容入口 | 采用严格三目录。结构清晰，符合“三个独立目录”要求，彻底消除语言混杂。 |
| 功能清单口径 | 仅三端原生核心；全量等价含库 API | 采用 HTTP 全量 + PHP 独有标注。既覆盖 PHP 真实能力，又明确 Rust/C++ 边界。 |
| 实施路线 | 最小改动扩展现有脚本；方案 A + CI | 采用契约驱动、分层落地。三端口径统一，可机器汇总；CI 超出本次范围。 |
| 部署环境 | Compose + 生产接入模拟；真实服务器 | 采用本机 Docker 三端并行。无需外部凭证，能完成真实功能与性能验证。 |
| 测试组织 | 沿用现有脚本；上游 PHPUnit + 适配 | 采用统一黑盒契约套件，保留现有单元测试。跨实现输出不能逐字节比较，黑盒断言更稳。 |
| 回退判定 | 保留兼容回退；不提供回退 | 采用不回退方案。Rust/C++ 只运行原生服务，PHP 独有能力仅由 PHP 提供。 |
| 性能报告 | 保留旧数据补缺；仅整理旧数据 | 采用同环境重跑并统一成一份 Markdown + JSON；旧报告归档到 `reports/history/`。 |
| 提交方式 | 最后单次推送；重建单次提交 | 保留历史、分批提交推送。可追溯，远端为空仓库可直接推。 |
| PHP 路由与导出代码归属 | 留在 `rust/compat/`；迁到 `php/compat/` | 迁到 `php/compat/`。router 与 export-config 均为 PHP 代码，归入 PHP 目录符合三目录边界。 |
| Compose 归属 | 各语言各自维护；统一 `deploy/compose.yaml` | 统一为 `deploy/compose.yaml`，各语言目录仅保留 Dockerfile。避免路径四处漂移。 |
| 功能清单格式 | YAML；JSON | 采用 JSON。YAML 需要额外依赖，JSON 可被 Python 标准库直接解析，清单可读性由 `reports/features.md` 补足。 |
| 跨语言缓存 | 各自私有缓存；共享 HTTP 缓存；共享产物文件 | 采用共享产物文件。三端用 stat 元数据生成同一 SHA-256 键，读写 `shared-v1`，热路径不读取源码内容。 |

## 最终设计

### 1. 仓库结构

```
minify/
├── README.md
├── LICENSE.txt
├── .gitignore
├── php/
│   ├── .htaccess
│   ├── .semver
│   ├── bootstrap.php
│   ├── composer.json / composer.lock
│   ├── config.php / groupsConfig.php
│   ├── index.php / utils.php
│   ├── lib/ builder/ static/
│   ├── compat/            # router.php、export-config.php
│   ├── deploy/            # Nginx、PHP-FPM 与 php.ini
│   └── Dockerfile
├── rust/
│   ├── src/ Cargo.toml Cargo.lock
│   ├── docs/
│   └── Dockerfile
├── cpp/
│   ├── src/ styles/ CMakeLists.txt
│   ├── docs/
│   └── Dockerfile
├── deploy/
│   ├── Dockerfile        # 单容器多服务镜像
│   ├── compose.yaml      # 唯一编排入口
│   ├── supervisord.conf  # 进程管理
│   ├── entrypoint.sh     # 导出配置并启动 Supervisor
│   └── nginx.conf        # 反向代理示例
├── __tests__/
│   ├── contract/          # features.json、features-options.json、run_contract.py
│   ├── shared-cache/      # 跨语言共享缓存验证
│   ├── fixtures/site/     # 提交的小型站点资源
│   ├── bench/             # 性能基准与报告生成
│   └── rust/ cpp/         # 现有单元/对照测试
└── reports/
    ├── design.md
    ├── features.md / features.json
    ├── features-options.md / features-options.json
    ├── performance.md / performance.json
    ├── performance-shared.md
    └── history/
```

### 2. 功能清单

`__tests__/contract/features.json` 由 PHP 源码审计生成，字段：`id`、`name`、`category`、`request`、`expect`、`applies`、可选 `note`。清单使用 JSON 而非 YAML，是为了让契约执行器只依赖 Python 标准库。类别：

1. 路由与参数：`/min/`、`/min/index.php`、无问号路径、重复参数、末尾版本号、空参数。
2. 文件选择：`f` 单/多、`b`、`g`、`groupsOnly`、`allowDirs`、扩展名一致性、缺失文件。
3. 压缩行为：JS、CSS、`noMinPattern`、仅合并、BOM/空文件/编码。
4. 样式预处理：LESS、SCSS、缩进 Sass、`@import`、URL 改写。
5. HTTP 语义：gzip/x-gzip、ETag、Last-Modified、304、Cache-Control、Content-Type/Charset、HEAD、400/404。
6. 调试：`debug` 参数、Cookie、行号与文件名。
7. 静态与 Builder：静态代际 URL、生成开关、Builder 读页面、Builder 写操作（PHP-only）。
8. 安全与缓存：目录穿越、符号链接、非法分组、并发同键、磁盘/内存缓存、mtime 失效。
9. PHP 库 API：`Minify::combine`、`Minify_getUri`、`Minify_mtime` 等（PHP-only）。

### 3. 断言与结果判定

- 跨实现不断言逐字节相等；断言状态码、头部、gzip 可解压、注释/空白去除、顺序、URL 改写、ETag/304 行为。
- 仅对原样合并、免压缩场景断言精确正文。
- JS 产物用 Node 做语法检查；CSS 断言地址改写、规则顺序和注释去除。
- Rust/C++ 只跑原生服务：通过 `NATIVE`；失败 `FAIL`；清单不适用 `N/A`。
- 执行器 `run_contract.py` 仅用 Python 标准库，输出 `features.json` 与 Markdown 矩阵。

### 4. 部署

- `deploy/compose.yaml` 只定义一个 `minify-all` 容器，镜像由 `deploy/Dockerfile` 构建。
- 容器内由 Supervisor 启动 Nginx/PHP-FPM `8091`、Rust `8080`、C++ `8082`。
- 启动脚本先用 PHP 导出 `config.json`，并设置 Rust/C++ 的独立缓存子目录；PHP 继续使用原缓存路径。
- 站点共享只读挂载；静态目录共享；健康检查探测 PHP、Rust、C++ 三个端口。
- 三端共享 `/opt/tuniu/minify_cache/shared/shared-v1` 产物缓存，键由请求选项和源文件 `stat` 元数据生成，仅使用 SHA-256，不读取文件内容。
- 共享缓存写入使用临时文件加原子 rename；后台清理进程删除 7 天前的文件。
- 启用 Builder 或 `compat_only` 时 Rust/C++ 退出，PHP 继续服务；保留 Nginx 接入示例 `deploy/nginx.conf`。

### 5. 性能

- `__tests__/bench/` 以 HTTP 端到端为主，测量冷生成、热命中、仅改版本、32 路并发和产物体积；按轮换顺序请求、新建 TCP、预热。计算阶段数据保留在 `reports/history/` 的旧报告中。
- 输出带环境指纹（OS、CPU、Docker、镜像、PHP 版本、git commit）的 `performance.json`。
- 由脚本生成 `performance.md`，包含中位数/P95、冷/热、并发、产物体积、结论与局限。单容器模式下 CPU 与内存由三端共享，报告不按服务拆分资源。
- 旧报告归档 `reports/history/`。

### 6. 实施与提交顺序

1. `refactor(repo)`：三目录迁移、路径修复、镜像可构建。
2. `feat(contract)`：功能清单、契约执行器、fixtures，PHP 基线跑通。
3. `fix(rust/cpp)`：按清单修复原生差异；不可修项按约定标记。
4. `feat(deploy)`：统一 Compose 与健康检查。
5. `docs(reports)`：功能矩阵、性能报告、README。
6. `push origin main`。

## 风险与应对

- **跨实现输出差异**：分层断言，避免逐字节比较导致误报。
- **原生能力缺口**：以“修复可修项 + 明确 PHP 独有标注”收口，不扩大范围重写 Builder/库 API。
- **构建环境差异**：所有数据在 Docker 内产生，报告标注环境，不做线上外推。
- **推送认证**：若无法非交互认证，完成本地全部工作后由用户执行推送。
