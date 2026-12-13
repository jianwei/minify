<?php

declare(strict_types=1);

if (PHP_SAPI !== 'cli') {
    http_response_code(404);
    return;
}

/**
 * 转换文件分组。无法表示的 PHP 对象继续交给原服务。
 *
 * @param array<mixed> $groups
 * @return object 分组名称到文件列表的映射
 */
function exportGroups(array $groups, bool &$compatOnly): object
{
    $exported = [];
    foreach ($groups as $name => $sources) {
        if (is_object($sources)) {
            $compatOnly = true;
            continue;
        }
        $files = [];
        foreach ((array) $sources as $source) {
            if (!is_string($source)) {
                $compatOnly = true;
                continue 2;
            }
            $files[] = $source;
        }
        $exported[$name] = $files;
    }
    return (object) $exported;
}

/**
 * 读取和验证旧配置并导出 Rust 服务支持的 JSON 字段。
 */
function exportConfig(Minify\App $app, string $root, string $serverDocRoot): array
{
    $config = $app->config;
    $options = $config->serveOptions;
    $minApp = $options['minApp'] ?? [];
    $compatibleOptions = [
        'minApp', 'maxAge', 'rewriteCssUris', 'bubbleCssImports', 'encodeOutput',
        'isPublic', 'invalidate', 'contentTypeCharset', 'encodeLevel',
    ];
    $compatibleMinApp = ['allowDirs', 'groupsOnly', 'noMinPattern'];
    $envArgs = $config->envArgs;
    // 变量形式配置的 documentRoot 会由 App 自动复制到 envArgs。
    $expectedEnv = ['server' => array_replace($_SERVER, ['DOCUMENT_ROOT' => $config->documentRoot])];
    $compatOnly = $config->factories !== [] || $config->errorLogger
        || ($config->cachePath && !is_string($config->cachePath) && !($config->cachePath instanceof Minify_Cache_Shared))
        || ($envArgs !== [] && $envArgs !== $expectedEnv)
        || array_diff(array_keys($options), $compatibleOptions) !== []
        || array_diff(array_keys($minApp), $compatibleMinApp) !== [];

    $groups = exportGroups($app->groupsConfig, $compatOnly);
    $symlinks = $config->symlinks;
    $allowDirs = (array) ($minApp['allowDirs'] ?? ($symlinks === [] ? ['//'] : []));
    $previousAliases = [];
    foreach ($symlinks as $alias => $target) {
        $prefix = rtrim((string) $alias, '/') . '/';
        foreach ($previousAliases as $previous) {
            // JSON 对象在 Rust 中按键排序，重叠别名的匹配顺序需保留在 PHP 中。
            if (str_starts_with($previous, $prefix)) {
                $compatOnly = true;
            }
        }
        $previousAliases[] = $prefix;
        $allowDirs[] = $target;
    }

    $output = [
        'doc_root' => $config->documentRoot ?: $serverDocRoot,
        'cache_dir' => is_string($config->cachePath) && $config->cachePath !== ''
            ? $config->cachePath
            : sys_get_temp_dir() . '/minify-rust',
        'shared_cache_dir' => getenv('MINIFY_SHARED_CACHE') ?: '',
        'allow_dirs' => array_values(array_unique($allowDirs)),
        'symlinks' => (object) $symlinks,
        'groups' => $groups,
        'groups_only' => (bool) ($minApp['groupsOnly'] ?? false),
        'enable_static' => (bool) $config->enableStatic,
        'static_dir' => $root . '/static',
        'enable_builder' => (bool) $config->enableBuilder,
        'builder_auth' => (bool) $config->builderPassword,
        'uploader_hours_behind' => (int) $config->uploaderHoursBehind,
        'concat_only' => (bool) $config->concatOnly,
        'rewrite_css_uris' => (bool) ($options['rewriteCssUris'] ?? true),
        'bubble_css_imports' => (bool) ($options['bubbleCssImports'] ?? false),
        'max_age' => max(0, (int) ($options['maxAge'] ?? 1800)),
        'allow_debug' => (bool) $config->allowDebugFlag,
        'encode_output' => (bool) ($options['encodeOutput'] ?? function_exists('gzdeflate')),
        'encode_level' => (int) ($options['encodeLevel'] ?? 9),
        'is_public' => (bool) ($options['isPublic'] ?? true),
        'invalidate' => (bool) ($options['invalidate'] ?? false),
        'charset' => array_key_exists('contentTypeCharset', $options)
            ? (string) ($options['contentTypeCharset'] ?: '')
            : 'utf-8',
    ];

    if (is_numeric($config->uploaderHoursBehind) &&
        (float) $config->uploaderHoursBehind !== (float) $output['uploader_hours_behind']
    ) {
        $compatOnly = true;
    }
    if ($output['encode_level'] < 0 || $output['encode_level'] > 9) {
        $compatOnly = true;
        $output['encode_level'] = 9;
    }
    if (isset($minApp['noMinPattern'])) {
        if ($minApp['noMinPattern'] === false || $minApp['noMinPattern'] === '') {
            $output['no_min_pattern'] = null;
        } else {
            // 自定义 PCRE 由 PHP 执行，避免改变正则的匹配语义。
            $compatOnly = true;
        }
    }
    $output['compat_only'] = $compatOnly;

    return $output;
}

if ($argc !== 2 || !is_dir($argv[1])) {
    fwrite(STDERR, "用法 php php/compat/export-config.php DOCUMENT_ROOT\n");
    exit(2);
}

$docRoot = realpath($argv[1]);
if ($docRoot === false) {
    fwrite(STDERR, "无法解析 DOCUMENT_ROOT\n");
    exit(2);
}

$_SERVER['DOCUMENT_ROOT'] = $docRoot;
$_SERVER['QUERY_STRING'] = '';
$_SERVER['REQUEST_URI'] = '/min/';

$root = dirname(__DIR__);
ob_start(static fn (string $contents): string => '');
try {
    $app = require $root . '/bootstrap.php';
    $configuration = exportConfig($app, $root, $docRoot);
    $json = json_encode($configuration, JSON_THROW_ON_ERROR | JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES);
} catch (Throwable $error) {
    ob_end_clean();
    fwrite(STDERR, '无法导出 Minify 配置：' . $error->getMessage() . PHP_EOL);
    exit(1);
}
ob_end_clean();
echo $json, PHP_EOL;
