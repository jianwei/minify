<?php

declare(strict_types=1);

// 本测试在带有 PHP 8.1+ 和 Composer 依赖的环境运行。
function verify(bool $passed, string $name): void
{
    if (!$passed) {
        throw new RuntimeException($name);
    }
}

/** @return array{body: string, headers: list<string>} */
function fetch(string $address, string $path, ?string $acceptEncoding = null): array
{
    $options = ['follow_location' => 0, 'ignore_errors' => true, 'timeout' => 5];
    if ($acceptEncoding !== null) {
        $options['header'] = ['Accept-Encoding: ' . $acceptEncoding];
    }
    $handle = fopen('http://' . $address . $path, 'rb', false, stream_context_create(['http' => $options]));
    verify(is_resource($handle), '无法访问 PHP 测试入口');
    try {
        return ['body' => stream_get_contents($handle), 'headers' => stream_get_meta_data($handle)['wrapper_data']];
    } finally {
        fclose($handle);
    }
}

function currentExport(string $root, string $serverDocRoot): array
{
    $command = [PHP_BINARY, $root . '/compat/export-config.php', $serverDocRoot];
    $proc = proc_open($command, [1 => ['pipe', 'w']], $pipes);
    verify(is_resource($proc), '无法运行配置导出');
    $json = stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    verify(proc_close($proc) === 0, '配置导出失败');
    return json_decode($json, true, flags: JSON_THROW_ON_ERROR);
}

$phpRoot = getenv('MINIFY_PHP_ROOT') ?: dirname(__DIR__, 2) . '/php';
$probe = stream_socket_server('tcp://127.0.0.1:0');
verify(is_resource($probe), '无法为 PHP 测试入口选择端口');
$address = stream_socket_get_name($probe, false);
fclose($probe);

$site = sys_get_temp_dir() . '/minify-compat-' . bin2hex(random_bytes(8));
mkdir($site, 0700);
mkdir($site . '/cache', 0700);
mkdir($site . '/compat', 0700);
mkdir($site . '/js', 0700);
mkdir($site . '/static', 0700);
file_put_contents($site . '/js/a.js', "var alpha = [1];\n// api comment\n");
file_put_contents($site . '/js/b.js', "var beta = [2];\n");
foreach (['bootstrap.php', 'index.php'] as $file) {
    copy($phpRoot . '/' . $file, $site . '/' . $file);
}
foreach (['compat/router.php', 'compat/export-config.php', 'static/gen.php', 'static/lib.php'] as $file) {
    copy($phpRoot . '/' . $file, $site . '/' . $file);
}
foreach (['builder', 'vendor', 'lib'] as $directory) {
    symlink($phpRoot . '/' . $directory, $site . '/' . $directory);
}
file_put_contents($site . '/groupsConfig.php', "<?php return ['styles' => ['//sample.less']];\n");
file_put_contents($site . '/sample.less', "@accent: #fff;\na { color: @accent; }\n");
file_put_contents($site . '/sample.scss', "\$accent: #fff;\na { color: \$accent; }\n");
$cache = var_export($site . '/cache', true);
file_put_contents($site . '/config.php', "<?php\n\$min_cachePath = $cache;\n");

$proc = null;
try {
    $export = currentExport($site, $site);
    verify($export['groups'] === ['styles' => ['//sample.less']], '纯文件分组导出不一致');
    verify($export['compat_only'] === false, '默认配置进入 PHP 专用模式');
    verify(!isset($export['builder_password']), 'Rust 配置包含 PHP 密钥字段');
    file_put_contents($site . '/config.php', "\$min_factories['controller'] = static function () {};\n", FILE_APPEND);
    verify(currentExport($site, $site)['compat_only'] === true, '漏报自定义 PHP 控制器');
    file_put_contents($site . '/config.php', "<?php\n\$min_cachePath = $cache;\n");
    file_put_contents($site . '/groupsConfig.php', "<?php return ['special' => (object) ['source' => 'sample.less']];\n");
    verify(currentExport($site, $site)['compat_only'] === true, '漏报 PHP 分组对象');
    file_put_contents($site . '/groupsConfig.php', "<?php return ['styles' => ['//sample.less']];\n");

    $command = [PHP_BINARY, '-d', 'display_errors=Off', '-S', $address, '-t', $site, $site . '/compat/router.php'];
    $proc = proc_open($command, [1 => ['file', '/dev/null', 'a'], 2 => ['pipe', 'w']], $pipes);
    verify(is_resource($proc), '无法启动 PHP 测试入口');
    stream_set_timeout($pipes[2], 5);
    verify(str_contains((string) fgets($pipes[2]), 'started'), 'PHP 测试入口在超时前未启动');

    $query = fetch($address, '/min/?f=sample.less');
    $legacy = fetch($address, '/min/f=sample.less&20261212', 'gzip');
    $group = fetch($address, '/min/?g=styles');
    verify(str_contains($query['headers'][0], '200 OK'), 'LESS 入口未返回成功状态');
    verify(str_contains($query['body'], 'a{color:#fff}'), 'LESS 编译结果不一致');
    verify($query['body'] === $group['body'], '分组分支的 LESS 不一致');
    verify(gzdecode($legacy['body']) === $query['body'], '路径式 URL 的 gzip 结果不一致');
    verify(in_array('Content-Encoding: gzip', $legacy['headers'], true), '路径式 URL 缺少 gzip 响应头');
    verify(in_array('Cache-Control: max-age=31536000', $legacy['headers'], true), '数字版本缓存时间不一致');
    require_once $phpRoot . '/vendor/autoload.php';
    $_SERVER['DOCUMENT_ROOT'] = $site;
    $_SERVER['REQUEST_URI'] = '/';
    $_SERVER['REQUEST_TIME'] = time();
    require_once $phpRoot . '/utils.php';
    $uri = Minify_getUri('js', ['rewriteWorks' => false]);
    verify(str_contains($uri, '/min/?g=js') && str_contains($uri, '&amp;'), 'Minify_getUri 分组 URI 不一致');
    $files = ['//js/a.js'];
    verify(Minify_mtime($files) === filemtime($site . '/js/a.js'), 'Minify_mtime 结果不一致');
    $combined = (require $phpRoot . '/bootstrap.php')->minify->combine($files);
    verify(str_contains($combined, 'alpha') && !str_contains($combined, 'api comment'), 'Minify::combine 结果不一致');
    mkdir($site . '/allow');
    mkdir($site . '/allow-copy');
    file_put_contents($site . '/allow/source.js', 'window.example = true;');
    file_put_contents($site . '/allow-copy/source.js', 'window.example = false;');
    $factory = new Minify_Source_Factory(new Minify_Env(['server' => ['DOCUMENT_ROOT' => $site]]), [
        'allowDirs' => [$site . '/allow'],
    ]);
    verify($factory->makeSource($site . '/allow/source.js')->getContent() === 'window.example = true;', '合法允许目录被拒绝');
    try {
        $factory->makeSource($site . '/allow-copy/source.js');
        throw new RuntimeException('未配置的目录被允许');
    } catch (Minify_Source_FactoryException) {
        // 相似名称的相邻目录不在配置范围内。
    }
    if (class_exists(ScssPhp\ScssPhp\Compiler::class)) {
        $scss = fetch($address, '/min/?f=sample.scss');
        verify(str_contains($scss['headers'][0], '200 OK'), 'SCSS 入口未返回成功状态');
        verify(str_contains($scss['body'], 'a{color:#fff}'), 'SCSS 编译结果不一致');
    }
    verify(str_contains(fetch($address, '/min/builder/')['body'], 'This application is not enabled.'), 'Builder 默认行为不一致');
    verify(str_contains(fetch($address, '/min/static/gen.php')['body'], 'Minify static serving is not enabled'), '静态服务默认行为不一致');
    verify(str_contains(fetch($address, '/min/compat/export-config.php')['headers'][0], '404'), '兼容脚本暴露给 HTTP');
    verify(str_contains(fetch($address, '/min/static/1/f=a/../sample.css')['headers'][0], '400'), '静态生成接受父目录路径');
    echo "PHP 兼容回归通过\n";
} finally {
    if (is_resource($proc)) {
        proc_terminate($proc);
        fclose($pipes[2]);
        proc_close($proc);
    }
    $iterator = new RecursiveIteratorIterator(
        new RecursiveDirectoryIterator($site, FilesystemIterator::SKIP_DOTS),
        RecursiveIteratorIterator::CHILD_FIRST
    );
    foreach ($iterator as $path) {
        if ($path->isDir() && !$path->isLink()) {
            rmdir($path->getPathname());
        } else {
            unlink($path->getPathname());
        }
    }
    rmdir($site);
}
