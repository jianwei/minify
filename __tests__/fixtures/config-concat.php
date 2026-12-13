<?php
/**
 * 仅合并模式测试配置：保留注释和空白，不做代码压缩。
 */

$min_cachePath = '/opt/tuniu/minify_cache';
$min_symlinks['//__mutable'] = '/mutable';

// 设置 MINIFY_SHARED_CACHE 后，PHP、Rust、C++ 共用同一份产物缓存。
$min_shared_cache = getenv('MINIFY_SHARED_CACHE');
if ($min_shared_cache !== false && $min_shared_cache !== '') {
    $min_cachePath = new Minify_Cache_Shared($min_shared_cache);
}
$min_concatOnly = true;
$min_serveOptions['maxAge'] = 1800;
$min_serveOptions['minApp']['allowDirs'] = ['//'];
