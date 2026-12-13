<?php

/**
 * 三语言共享的磁盘产物缓存。
 *
 * 文件名由共享键决定，内容为压缩合并后的原始字节，gzip 使用独立键。
 */
class Minify_Cache_Shared implements Minify_CacheInterface
{
    /** @var string */
    private $directory;

    /**
     * @param string $directory 共享缓存根目录
     */
    public function __construct($directory)
    {
        $this->directory = rtrim($directory, '/');
        $namespace = $this->directory . '/shared-v1';
        if (!is_dir($namespace)) {
            mkdir($namespace, 0770, true);
        }
    }

    public function store($id, $data)
    {
        $path = $this->path($id);
        $temporary = tempnam(dirname($path), '.part-');
        if ($temporary === false) {
            return false;
        }
        $written = file_put_contents($temporary, $data);
        if ($written === false) {
            unlink($temporary);
            return false;
        }
        chmod($temporary, 0660);
        if (!rename($temporary, $path)) {
            unlink($temporary);
            return false;
        }
        return true;
    }

    public function getSize($id)
    {
        $path = $this->path($id);
        return is_file($path) ? (int) filesize($path) : 0;
    }

    public function isValid($id, $srcMtime)
    {
        // 缓存键已经包含源文件元数据，存在即可用。
        return is_file($this->path($id));
    }

    public function display($id)
    {
        $path = $this->path($id);
        if (is_file($path)) {
            readfile($path);
        }
    }

    public function fetch($id)
    {
        $path = $this->path($id);
        if (!is_file($path)) {
            return '';
        }
        $content = file_get_contents($path);
        return $content === false ? '' : $content;
    }

    private function path($id)
    {
        $name = preg_replace('/[^a-zA-Z0-9.]/', '', (string) $id);
        return $this->directory . '/shared-v1/' . $name . '.cache';
    }
}
