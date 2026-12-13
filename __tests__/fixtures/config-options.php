<?php
/**
 * 可选能力测试配置：启用 Builder 与静态生成，关闭 Builder 认证。
 */

$min_cachePath = '/opt/tuniu/minify_cache';
$min_enableStatic = true;
$min_enableBuilder = true;
$min_builderPassword = '';
$min_allowDebugFlag = true;
$min_serveOptions['maxAge'] = 1800;
$min_serveOptions['minApp']['allowDirs'] = ['//'];
$min_serveOptions['minApp']['groupsOnly'] = false;
