<?php
/**
 * 仅合并模式测试配置：保留注释和空白，不做代码压缩。
 */

$min_cachePath = '/opt/tuniu/minify_cache';
$min_concatOnly = true;
$min_serveOptions['maxAge'] = 1800;
$min_serveOptions['minApp']['allowDirs'] = ['//'];
