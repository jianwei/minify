# PHP 兼容服务

Rust 入口继续接收原 Minify URL。PHP 业务可继续调用原 Composer 库和辅助函数。Rust 直接处理普通 LESS、SCSS 和缩进 Sass。需要旧运行时的请求通过 Rust 转发到独立的内部 PHP 服务，包含部分旧式 LESS 语法、PHP 自定义配置和已启用的 Builder 页面。部署和缓存说明见[使用指南](usage.md)。

## 导出部署配置

先在现有 PHP 部署安装 Composer 依赖，再从仓库根目录运行以下命令。给出的目录是现有 Web 服务文档根目录，导出的路径需要在 Rust 和 PHP 容器中以相同位置挂载。

```sh
php rust/compat/export-config.php /var/www/html > rust/minify.local.json
```

设置 `MINIFY_CONFIG` 指向导出的 JSON，设置 `MINIFY_PHP_ORIGIN` 为兼容服务的 HTTP 地址，例如 `http://minify-php:80`。保持原 PHP 配置、分组文件与资源在兼容容器中可用。导出保留文档根、目录限制、文件组、缓存参数和功能开关。Builder 密码仍由 PHP 配置管理，导出值只表明是否需要认证。

配置导出读取运行结果。它会为可检测的 PHP 对象、工厂、特殊配置和自定义 PCRE 设置 `compat_only`。若配置依赖每个请求的主机、Cookie 或其他环境参数，请将 `compat_only` 设为 `true` 并配置 PHP 后端。

## 运行 PHP 后端

`rust/deploy/compat.Dockerfile` 使用 PHP 8.4 Apache 与锁定的 Composer 依赖。HTTP 端口应只在代理所在的内部 Docker 网络访问。Apache 将 `/min` 和 `/min/` 路径交给固定路由，拒绝直接访问文档根中的资源或脚本。URL 参数由原 4.0.2 入口处理。保留相同的文件访问配置，并为 PHP 缓存和启用的静态目录提供写权限。 [Apache AliasMatch](https://httpd.apache.org/docs/2.4/en/mod/mod_alias.html#aliasmatch)

```sh
docker build -f rust/deploy/compat.Dockerfile -t minify-php-compat .
```

为验证原 PHP 行为，可在隔离环境运行以下回归脚本。该脚本使用 PHP CLI 内置服务器进行功能测试。部署使用上面的 Apache 镜像。

```sh
php __tests__/rust/compat-php.php
```
