<?php

/**
 * 生成 PHP、Rust、C++ 共用的产物缓存键。
 *
 * 键只使用请求选择和源文件 stat 元数据，不读取文件内容。
 */
class Minify_SharedCacheKey
{
    public const VERSION = 'minify-shared-v1';

    /**
     * @param Minify_SourceInterface[] $sources
     * @param array                    $options
     * @return string|null
     */
    public static function fromSources(array $sources, array $options)
    {
        $entries = array();
        $missing = false;
        $kind = self::kind($options);
        if ($kind === null) {
            return null;
        }
        $cssOptions = isset($options['minifierOptions']['text/css'])
            ? $options['minifierOptions']['text/css']
            : array();
        $docRoot = isset($cssOptions['docRoot']) ? (string) $cssOptions['docRoot'] : '';
        $symlinks = isset($cssOptions['symlinks']) && is_array($cssOptions['symlinks'])
            ? $cssOptions['symlinks']
            : array();

        foreach ($sources as $source) {
            if ($source->getId() === 'id::missingFile') {
                $missing = true;
                continue;
            }
            $path = $source->getFilePath();
            if (!$path) {
                return null;
            }
            $real = realpath($path);
            if ($real === false) {
                return null;
            }
            $stat = stat($real);
            if ($stat === false) {
                return null;
            }
            $publicDir = $kind === 'css'
                ? self::publicDirectory($real, $docRoot, $symlinks)
                : '';
            if ($publicDir === null) {
                return null;
            }
            $entries[] = array(
                'path' => $real,
                'publicDir' => $publicDir,
                'skip' => self::isSkipped($source) ? '1' : '0',
                'dev' => (string) $stat['dev'],
                'ino' => (string) $stat['ino'],
                'size' => (string) $stat['size'],
                'mtime' => (string) $source->getLastModified(),
                'ctime' => (string) $stat['ctime'],
            );
        }
        if (!$entries) {
            return null;
        }

        $fields = array(
            self::VERSION,
            $kind,
            (string) $options['encodeLevel'],
            $options['concatOnly'] ? '1' : '0',
            $options['rewriteCssUris'] ? '1' : '0',
            $options['bubbleCssImports'] ? '1' : '0',
            isset($options['contentTypeCharset']) ? (string) $options['contentTypeCharset'] : 'utf-8',
            $missing ? '1' : '0',
            (string) count($entries),
        );
        foreach ($entries as $entry) {
            foreach ($entry as $value) {
                $fields[] = $value;
            }
        }

        $data = '';
        foreach ($fields as $field) {
            $data .= pack('N', strlen($field)) . $field;
        }
        return hash('sha256', $data);
    }

    private static function kind(array $options)
    {
        if (!isset($options['contentType'])) {
            return null;
        }
        if ($options['contentType'] === Minify::TYPE_JS) {
            return 'js';
        }
        if ($options['contentType'] === Minify::TYPE_CSS) {
            return 'css';
        }
        return null;
    }

    private static function isSkipped(Minify_SourceInterface $source)
    {
        if ($source->getMinifier() === 'Minify::nullMinifier') {
            return true;
        }
        $options = $source->getMinifierOptions();
        return is_array($options)
            && array_key_exists('compress', $options)
            && $options['compress'] === false;
    }

    private static function publicDirectory($path, $docRoot, array $symlinks)
    {
        $directory = dirname($path);
        foreach ($symlinks as $link => $target) {
            if (strpos($link, '//') !== 0) {
                continue;
            }
            $target = rtrim((string) $target, '/');
            if ($directory !== $target && strpos($directory, $target . '/') !== 0) {
                continue;
            }
            $suffix = substr($directory, strlen($target));
            $prefix = trim(substr($link, 2), '/');
            $combined = trim($prefix . $suffix, '/');
            return $combined === '' ? '/' : '/' . $combined . '/';
        }
        if ($docRoot === '') {
            return '/';
        }
        $root = realpath($docRoot);
        if ($root === false) {
            return null;
        }
        $root = rtrim($root, '/');
        if ($directory === $root) {
            return '/';
        }
        if (strpos($directory, $root . '/') !== 0) {
            return null;
        }
        return '/' . substr($directory, strlen($root) + 1) . '/';
    }
}
