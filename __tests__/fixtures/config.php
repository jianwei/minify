<?php
/**
 * 契约测试站点配置：与出厂默认行为一致，仅放开调试以覆盖 debug 用例。
 */

$min_cachePath = '/opt/tuniu/minify_cache';
$min_enableStatic = false;
$min_enableBuilder = false;
$min_concatOnly = false;
$min_allowDebugFlag = true;
$min_serveOptions['maxAge'] = 1800;
$min_serveOptions['minApp']['allowDirs'] = ['//'];
$min_serveOptions['minApp']['groupsOnly'] = false;
