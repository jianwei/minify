<?php

declare(strict_types=1);

// PHP 兼容服务的路由表只接受 Minify 原有入口。
$root = dirname(__DIR__);
$requestUri = $_SERVER['REQUEST_URI'] ?? '/';
[$path] = explode('?', $requestUri, 2);
$entry = null;

if (in_array($path, ['/min', '/min/', '/min/index.php'], true)) {
    $entry = '/min/index.php';
} elseif (preg_match('~^/min/([bfg]=.*)$~D', $path, $match) === 1) {
    // 与根目录 .htaccess 一致，路径参数替换原查询串。
    $_SERVER['QUERY_STRING'] = $match[1];
    parse_str($match[1], $_GET);
    $_REQUEST = array_merge($_GET, $_POST);
    $entry = '/min/index.php';
} elseif (in_array($path, ['/min/builder', '/min/builder/'], true)) {
    if ($path === '/min/builder') {
        $query = $_SERVER['QUERY_STRING'] ?? '';
        header('Location: /min/builder/' . ($query === '' ? '' : '?' . $query), true, 301);
        return;
    }
    $entry = '/min/builder/index.php';
} elseif (in_array($path, ['/min/builder/index.php', '/min/builder/ocCheck.php', '/min/builder/test.php'], true)) {
    $entry = $path;
} elseif (in_array($path, [
    '/min/builder/_index.js',
    '/min/builder/bm.js',
    '/min/builder/bm2.js',
    '/min/builder/jquery-1.12.4.min.js',
    '/min/builder/rewriteTest.js',
], true)) {
    header('Content-Type: application/javascript; charset=utf-8');
    readfile($root . substr($path, strlen('/min')));
    return;
} elseif ($path === '/min/static') {
    $query = $_SERVER['QUERY_STRING'] ?? '';
    header('Location: /min/static/' . ($query === '' ? '' : '?' . $query), true, 301);
    return;
} elseif (str_starts_with($path, '/min/static/')) {
    $relative = substr($requestUri, strlen('/min/static/'));
    $decoded = rawurldecode($relative);
    // 生成器会将 URL 的路径部分用作磁盘文件名。
    if (preg_match('~(?:^|/)\.{1,2}(?:/|$)~', $decoded) === 1 || preg_match('~[\x00-\x1f\x7f\\\\]~', $decoded) === 1) {
        http_response_code(400);
        return;
    }
    $entry = '/min/static/gen.php';
}

if ($entry === null) {
    http_response_code(404);
    return;
}

$_SERVER['SCRIPT_NAME'] = $entry;
$_SERVER['PHP_SELF'] = $entry;
$_SERVER['SCRIPT_FILENAME'] = $root . substr($entry, strlen('/min'));
require $_SERVER['SCRIPT_FILENAME'];
