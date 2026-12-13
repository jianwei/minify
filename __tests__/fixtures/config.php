<?php
/**
 * 契约测试站点配置：与出厂默认行为一致，仅放开调试以覆盖 debug 用例。
 */

$min_cachePath = '/opt/tuniu/minify_cache';
$min_symlinks['//__mutable'] = '/mutable';

// 设置 MINIFY_SHARED_CACHE 后，PHP、Rust、C++ 共用同一份产物缓存。
$min_shared_cache = getenv('MINIFY_SHARED_CACHE');
if ($min_shared_cache !== false && $min_shared_cache !== '') {
    $min_cachePath = new Minify_Cache_Shared($min_shared_cache);
}
$min_enableStatic = false;
$min_enableBuilder = false;
$min_concatOnly = false;
$min_allowDebugFlag = true;
$min_serveOptions['maxAge'] = 1800;
$min_serveOptions['minApp']['allowDirs'] = ['//'];
$min_serveOptions['minApp']['groupsOnly'] = false;
