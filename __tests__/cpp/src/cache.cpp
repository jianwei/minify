#include "cache.hpp"

#include <atomic>
#include <barrier>
#include <cstdlib>
#include <fstream>
#include <iostream>
#include <vector>
#include <zlib.h>

namespace {
using minify::fs::path;

void check(bool passed, const char *message) {
    if (!passed)
        throw std::runtime_error(message);
}

struct Sandbox {
    path root;
    minify::Config config;

    Sandbox() {
        auto name = (minify::fs::temp_directory_path() / "minify-cpp-cache.XXXXXX").string();
        check(mkdtemp(name.data()) != nullptr, "无法创建临时测试目录");
        root = name;
        config.doc_root = root;
        config.cache_dir = root / "cache";
        config.disk_mib = 1;
    }

    ~Sandbox() {
        std::error_code error;
        minify::fs::remove_all(root, error);
    }
};

void write(const path &file, std::string_view contents) {
    std::ofstream stream(file, std::ios::binary | std::ios::trunc);
    stream.write(contents.data(), static_cast<std::streamsize>(contents.size()));
    check(bool(stream), "无法写入测试文件");
}

minify::Selection selected(const path &file, std::string logical = "/example.js") {
    minify::Selection selection;
    selection.sources.push_back({file, std::move(logical), false, 0});
    return selection;
}

std::vector<path> entries(const minify::Config &config) {
    std::vector<path> result;
    for (const auto &item : minify::fs::directory_iterator(config.cache_dir / "cpp-v1")) {
        if (item.path().extension() == ".cache")
            result.push_back(item.path());
    }
    return result;
}

std::string gunzip(std::string data, std::size_t expected_bytes) {
    std::string result(expected_bytes, '\0');
    z_stream stream{};
    stream.next_in = reinterpret_cast<Bytef *>(data.data());
    stream.avail_in = static_cast<uInt>(data.size());
    stream.next_out = reinterpret_cast<Bytef *>(result.data());
    stream.avail_out = static_cast<uInt>(result.size());
    check(inflateInit2(&stream, 31) == Z_OK, "无法初始化 gzip 解压");
    const auto status = inflate(&stream, Z_FINISH);
    const auto size = stream.total_out;
    inflateEnd(&stream);
    check(status == Z_STREAM_END && size == expected_bytes, "gzip 产物不完整");
    return result;
}

void ordinary_and_gzip_share_plain_artifact() {
    const Sandbox site;
    const auto file = site.root / "example.js";
    write(file, "var sample = 1;");
    const auto selection = selected(file);
    minify::Cache cache(site.config);
    minify::Inputs first(1);
    const auto plain = cache.generate(site.config, selection, first, false, false);
    check(plain == "var sample=1;", "普通产物内容不正确");
    minify::Inputs second(1);
    const auto zipped = cache.generate(site.config, selection, second, false, true);
    check(!second[0], "生成 gzip 时没有复用普通产物");
    check(gunzip(zipped, plain.size()) == plain, "gzip 解压和普通响应不同");
    check(entries(site.config).size() == 2, "普通与 gzip 两种产物应独立缓存");
}

void content_change_with_restored_mtime_invalidates_old_artifact() {
    const Sandbox site;
    const auto file = site.root / "example.js";
    write(file, "var sample = 1;");
    const auto mtime = minify::fs::last_write_time(file);
    const auto selection = selected(file);
    minify::Cache cache(site.config);
    minify::Inputs first(1), second(1);
    check(cache.generate(site.config, selection, first, false, false) == "var sample=1;",
          "首次压缩内容不正确");
    write(file, "var sample = 2;");
    minify::fs::last_write_time(file, mtime);
    check(cache.generate(site.config, selection, second, false, false) == "var sample=2;",
          "恢复修改时间后返回了旧内容");
}

void release_path_change_with_unchanged_content_keeps_disk_key() {
    const Sandbox site;
    const auto first = site.root / "first.js";
    const auto second = site.root / "second.js";
    write(first, "var x = 7;");
    write(second, "var x = 7;");
    minify::Cache cache(site.config);
    minify::Inputs inputs_a(1), inputs_b(1);
    const auto before = cache.generate(site.config, selected(first), inputs_a, false, false);
    const auto after = cache.generate(site.config, selected(second), inputs_b, false, false);
    check(before == after && entries(site.config).size() == 1, "内容相同时未复用产物");
}

void corrupted_disk_artifact_is_rebuilt() {
    Sandbox site;
    site.config.memory_mib = 0;
    const auto file = site.root / "example.js";
    write(file, "var sample = 1;");
    const auto selection = selected(file);
    minify::Inputs first(1);
    const auto original =
        minify::Cache(site.config).generate(site.config, selection, first, false, false);
    const auto disk = entries(site.config).at(0);
    {
        std::fstream corrupt(disk, std::ios::in | std::ios::out | std::ios::binary);
        corrupt.seekp(-1, std::ios::end);
        corrupt.put('!');
        check(bool(corrupt), "无法生成损坏的缓存样本");
    }
    minify::Inputs second(1);
    const auto recovered =
        minify::Cache(site.config).generate(site.config, selection, second, false, false);
    check(recovered == original && minify::read_file(disk).ends_with(original),
          "磁盘损坏没有重新生成正确产物");
}

void disk_quota_ignores_parent_and_unrecognized_files() {
    Sandbox site;
    site.config.memory_mib = 0;
    minify::Cache cache(site.config);
    const auto parent_file = site.config.cache_dir / "php-artifact";
    const auto child_file = site.config.cache_dir / "cpp-v1" / "other";
    write(parent_file, "旧 PHP 缓存");
    write(child_file, "无关文件");
    const auto file = site.root / "precompiled.js";
    const auto selection = selected(file);
    for (const auto content : {'a', 'b'}) {
        minify::Inputs input{std::string("var body = '") + std::string(580000, content) + "';"};
        check(cache.generate(site.config, selection, input, false, false).size() > 580000,
              "磁盘配额样本有误");
    }
    const auto cached = entries(site.config);
    check(cached.size() == 1 && minify::fs::file_size(cached[0]) <= 1024 * 1024,
          "磁盘缓存没有按限额淘汰");
    check(minify::read_file(parent_file) == "旧 PHP 缓存" &&
              minify::read_file(child_file) == "无关文件",
          "缓存清理修改了无关文件");
}

void same_key_uses_one_generator_across_threads() {
    Sandbox site;
    site.config.disk_mib = 0;
    const auto file = site.root / "example.js";
    write(file, "var sample = 1;");
    minify::Cache cache(site.config);
    minify::Inputs fixture(1);
    const auto body = cache.generate(site.config, selected(file), fixture, false, false);
    const auto fresh_key = selected(file, "/new-combination.js");
    constexpr std::size_t count = 8;
    std::barrier start(count);
    std::atomic<unsigned> generated{0}, matching{0};
    std::vector<std::jthread> threads;
    for (std::size_t i = 0; i < count; ++i) {
        threads.emplace_back([&] {
            minify::Inputs input(1);
            start.arrive_and_wait();
            if (cache.generate(site.config, fresh_key, input, false, false) == body) {
                ++matching;
            }
            if (input[0])
                ++generated;
        });
    }
    threads.clear();
    check(matching == count && generated == 1, "同键冷请求重复生成或结果不同");
}

void memory_quota_keeps_three_quarters_for_generated_bundles() {
    Sandbox site;
    site.config.memory_mib = 1;
    site.config.disk_mib = 0;
    minify::Cache cache(site.config);
    const auto first = site.root / "first.js";
    const auto second = site.root / "second.js";
    write(first, "var a='" + std::string(400000, 'a') + "';");
    write(second, "var b='" + std::string(400000, 'b') + "';");
    minify::Inputs a(1), b(1), latest(1), older(1);
    const auto first_body = cache.generate(site.config, selected(first), a, false, false);
    const auto second_body = cache.generate(site.config, selected(second), b, false, false);
    check(cache.generate(site.config, selected(second), latest, false, false) == second_body &&
              !latest[0],
          "最近访问的产物没有留在内存中");
    check(cache.generate(site.config, selected(first), older, false, false) == first_body &&
              older[0].has_value(),
          "总产物内存超过预算后没有淘汰较旧产物");
}
} // namespace

int main() {
    try {
        ordinary_and_gzip_share_plain_artifact();
        content_change_with_restored_mtime_invalidates_old_artifact();
        release_path_change_with_unchanged_content_keeps_disk_key();
        corrupted_disk_artifact_is_rebuilt();
        disk_quota_ignores_parent_and_unrecognized_files();
        same_key_uses_one_generator_across_threads();
        memory_quota_keeps_three_quarters_for_generated_bundles();
    } catch (const std::exception &error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
