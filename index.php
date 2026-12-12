<?php
/**
 * Sets up MinApp controller and serves files
 *
 * DO NOT EDIT! Configure this utility via config.php and groupsConfig.php
 *
 * @package Minify
 */

$app = (require __DIR__ . '/bootstrap.php');
/* @var \Minify\App $app */

if ($app->env->get('f') === null && $app->env->get('g') === null) {
    header($app->config->enableBuilder ? 'Location: builder/' : 'Location: /');
    exit();
}

$app->runServer();
