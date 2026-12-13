<?php

declare(strict_types=1);

use JSMin\JSMin;

require dirname(__DIR__, 2) . '/php/vendor/autoload.php';

const WARMUP_ROUNDS = 10;
const GZIP_LEVEL = 9;
const NANOSECONDS_PER_MS = 1_000_000;
const JS_GLUE = "\n;";

/**
 * 在内存中复用 PHP 4.0.2 的逐文件 CSS 压缩和最终 @import 处理。
 */
final class CssStage extends Minify
{
    private array $uriOptions;

    public function __construct(string $directory, string $documentRoot)
    {
        parent::__construct(new Minify_Cache_Null());
        $this->options = $this->getDefaultOptions();
        $this->uriOptions = ['currentDir' => $directory, 'docRoot' => $documentRoot];
    }

    /** @param list<string> $parts */
    public function minifyParts(array $parts): string
    {
        $minified = [];
        foreach ($parts as $part) {
            $minified[] = Minify_CSSmin::minify($part, $this->uriOptions);
        }
        $css = implode('', $minified);

        return str_contains($css, '@import') ? $this->handleCssImports($css) : $css;
    }
}

/**
 * 读取阶段含 UTF-8 BOM 去除。JS 的三段计入总耗时，CSS 单独测一遍
 * 原文拼接，实际压缩阶段已包含逐文件 URI 改写、拼接和 @import 处理。
 *
 * @param list<Minify_Source> $sources
 * @return array<string, list<float>|int>
 */
function measureStages(array $sources, int $inputBytes, int $rounds, ?CssStage $css): array
{
    $samples = ['read' => [], 'join' => [], 'minify' => [], 'gzip' => [], 'total' => []];
    for ($iteration = -WARMUP_ROUNDS; $iteration < $rounds; ++$iteration) {
        $begin = hrtime(true);
        $parts = [];
        foreach ($sources as $source) {
            $parts[] = $source->getContent();
        }
        $afterRead = hrtime(true);
        if ($css === null) {
            $joined = implode(JS_GLUE, $parts);
            $afterJoin = hrtime(true);
            $minified = JSMin::minify($joined);
            $joinDuration = $afterJoin - $afterRead;
            $compressStarted = $afterJoin;
        } else {
            $minified = $css->minifyParts($parts);
            $compressStarted = $afterRead;
        }
        $afterMinify = hrtime(true);
        $encoded = gzencode($minified, GZIP_LEVEL);
        $afterGzip = hrtime(true);
        if ($encoded === false) {
            throw new RuntimeException('gzip 压缩失败。');
        }
        if ($css !== null) {
            // 纯 CSS 拼接独立测量，不加入整条路径。
            $joinStart = hrtime(true);
            $joined = implode('', $parts);
            $joinDuration = hrtime(true) - $joinStart;
        }
        if ($iteration >= 0) {
            $samples['read'][] = ($afterRead - $begin) / NANOSECONDS_PER_MS;
            $samples['join'][] = $joinDuration / NANOSECONDS_PER_MS;
            $samples['minify'][] = ($afterMinify - $compressStarted) / NANOSECONDS_PER_MS;
            $samples['gzip'][] = ($afterGzip - $afterMinify) / NANOSECONDS_PER_MS;
            $samples['total'][] = ($afterGzip - $begin) / NANOSECONDS_PER_MS;
        }
        unset($joined, $parts);
    }

    return $samples + [
        'input_bytes' => $inputBytes,
        'minified_bytes' => strlen($minified),
        'gzip_bytes' => strlen($encoded),
    ];
}

/**
 * @param list<string> $names
 * @return array{list<Minify_Source>, int}
 */
function readFixtureDefinition(string $directory, array $names): array
{
    $inputs = [];
    $size = 0;
    foreach ($names as $file) {
        $path = $directory . DIRECTORY_SEPARATOR . $file;
        if (!is_file($path) || !is_readable($path) || ($bytes = filesize($path)) === false) {
            throw new RuntimeException("无法读取样本 {$path}。");
        }
        $inputs[] = new Minify_Source(['filepath' => $path]);
        $size += $bytes;
    }
    return [$inputs, $size];
}

$rounds = filter_var($argv[2] ?? '200', FILTER_VALIDATE_INT, ['options' => ['min_range' => 1]]);
$samples = isset($argv[1]) ? realpath($argv[1]) : false;
if (!$samples || !is_dir($samples) || $rounds === false) {
    fwrite(STDERR, "用法 php stages.php <样本目录> [测试轮数]\n");
    exit(2);
}

$docRoot = dirname($samples);
$_SERVER['DOCUMENT_ROOT'] = $docRoot;
[$scripts, $jsBytes] = readFixtureDefinition($samples, ['js0.js', 'js1.js', 'js2.js']);
[$styles, $cssBytes] = readFixtureDefinition($samples, ['css0.css', 'css1.css']);
$result = [
    'JS' => measureStages($scripts, $jsBytes, $rounds, null),
    'CSS' => measureStages($styles, $cssBytes, $rounds, new CssStage($samples, $docRoot)),
];
echo json_encode($result, JSON_THROW_ON_ERROR) . PHP_EOL;
