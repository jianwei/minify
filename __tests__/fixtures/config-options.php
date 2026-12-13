<?php
/**
 * 可选能力测试配置：启用 Builder 与静态生成，关闭 Builder 认证。
 */

$min_cachePath = '/opt/tuniu/minify_cache';
$min_symlinks['//__mutable'] = '/mutable';

// 设置 MINIFY_SHARED_CACHE 后，PHP、Rust、C++ 共用同一份产物缓存。
$min_shared_cache = getenv('MINIFY_SHARED_CACHE');
if ($min_shared_cache !== false && $min_shared_cache !== '') {
    $min_cachePath = new Minify_Cache_Shared($min_shared_cache);
}
$min_enableStatic = true;
$min_enableBuilder = true;
$min_builderPassword = '';
$min_allowDebugFlag = true;
$min_serveOptions['maxAge'] = 1800;
$min_serveOptions['minApp']['allowDirs'] = ['//'];
$min_serveOptions['minApp']['groupsOnly'] = false;
