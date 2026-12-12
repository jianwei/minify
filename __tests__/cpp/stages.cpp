#include "transform.hpp"

#include <array>
#include <charconv>
#include <chrono>
#include <initializer_list>
#include <iostream>
#include <limits>
#include <nlohmann/json.hpp>

namespace {

using minify::Config;
using minify::Kind;
namespace fs = minify::fs;
using Clock = std::chrono::steady_clock;
using Milliseconds = std::chrono::duration<double, std::milli>;
using Json = nlohmann::json;

constexpr std::size_t warmup = 10;
constexpr int gzip_level = 9;

std::vector<std::string> read(const std::vector<fs::path>& paths) {
    std::vector<std::string> files;
    files.reserve(paths.size());
    for (const auto& path : paths) {
        files.push_back(minify::read_file(path));
    }
    return files;
}

std::string join(const std::vector<std::string>& parts, std::string_view separator) {
    std::size_t size = parts.empty() ? 0 : separator.size() * (parts.size() - 1);
    for (const auto& part : parts) {
        size += part.size();
    }
    std::string result;
    result.reserve(size);
    for (std::size_t index = 0; index < parts.size(); ++index) {
        if (index > 0) {
            result.append(separator);
        }
        result.append(parts[index]);
    }
    return result;
}

std::string minify_css(const Config& config, const std::vector<fs::path>& paths,
                       const std::vector<std::string>& files) {
    std::vector<std::string> output;
    output.reserve(files.size());
    for (std::size_t index = 0; index < files.size(); ++index) {
        output.push_back(minify::transform_css(
            files[index], minify::public_directory(config, paths[index]),
            false, config.rewrite_css_uris, false));
    }
    return minify::handle_imports(join(output, ""), config.bubble_css_imports);
}

std::string service_output(const Config& config, Kind kind,
                           const std::vector<fs::path>& paths,
                           const std::vector<std::string>& files) {
    minify::Selection selection;
    selection.kind = kind;
    minify::Inputs inputs;
    for (std::size_t index = 0; index < files.size(); ++index) {
        minify::Source source;
        source.path = paths[index];
        selection.sources.push_back(std::move(source));
        inputs.emplace_back(files[index]);
    }
    return minify::combine(config, selection, inputs, false);
}

Json benchmark(const fs::path& directory, Kind kind,
               std::initializer_list<std::string_view> names, std::size_t runs) {
    Config config;
    config.doc_root = directory.parent_path();
    const bool javascript = kind == Kind::Js;
    const std::string_view separator = javascript ? "\n;" : "";
    std::vector<fs::path> paths;
    std::uintmax_t input_size = 0;
    for (const auto name : names) {
        const auto& path = paths.emplace_back(directory / name);
        input_size += fs::file_size(path);
    }
    const auto fixture = read(paths);
    const auto expected = service_output(config, kind, paths, fixture);
    const auto expected_join = join(fixture, separator);
    const auto expected_gzip = minify::gzip(expected, gzip_level);
    std::array<std::vector<double>, 5> samples;
    for (auto& phase : samples) {
        phase.reserve(runs);
    }
    for (std::size_t index = 0; index < warmup + runs; ++index) {
        const auto started = Clock::now();
        const auto files = read(paths);
        const auto after_read = Clock::now();
        const auto combined = javascript ? join(files, separator) : std::string{};
        const auto before_minify = Clock::now();
        const auto transformed = javascript ? minify::minify_js(combined) : minify_css(config, paths, files);
        const auto after_minify = Clock::now();
        const auto compressed = minify::gzip(transformed, gzip_level);
        const auto finished = Clock::now();

        auto join_time = before_minify - after_read;
        if (!javascript) {
            // CSS 的实际转换已包含拼接。此处测原文拼接，放在总计之后。
            const auto begin = Clock::now();
            const auto raw = join(files, separator);
            join_time = Clock::now() - begin;
            if (raw != expected_join) {
                throw std::runtime_error("样本 CSS 拼接结果变化");
            }
        } else if (combined != expected_join) {
            throw std::runtime_error("样本 JS 拼接结果变化");
        }
        if (transformed != expected || compressed != expected_gzip) {
            throw std::runtime_error("阶段输出与实际服务处理不同");
        }
        if (index < warmup) {
            continue;
        }
        const std::array durations = {
            after_read - started, join_time, after_minify - before_minify,
            finished - after_minify, finished - started,
        };
        for (std::size_t phase = 0; phase < samples.size(); ++phase) {
            samples[phase].push_back(Milliseconds{durations[phase]}.count());
        }
    }
    return {
        {"input_bytes", input_size}, {"minified_bytes", expected.size()}, {"gzip_bytes", expected_gzip.size()},
        {"read", samples[0]}, {"join", samples[1]}, {"minify", samples[2]},
        {"gzip", samples[3]}, {"total", samples[4]},
    };
}

std::size_t parse_rounds(std::string_view value) {
    std::size_t rounds = 0;
    const auto parsed = std::from_chars(value.data(), value.data() + value.size(), rounds);
    if (parsed.ec != std::errc{} || parsed.ptr != value.data() + value.size()
        || rounds == 0 || rounds > std::numeric_limits<std::size_t>::max() - warmup) {
        throw std::runtime_error("测量次数必须是正整数");
    }
    return rounds;
}

} // namespace

int main(int argc, char* argv[]) {
    try {
        if (argc != 3) {
            throw std::runtime_error("用法 cpp-stages <样本目录> <测量次数>");
        }
        const auto directory = fs::canonical(argv[1]);
        const auto rounds = parse_rounds(argv[2]);
        const Json result = {
            {"JS", benchmark(directory, Kind::Js, {"js0.js", "js1.js", "js2.js"}, rounds)},
            {"CSS", benchmark(directory, Kind::Css, {"css0.css", "css1.css"}, rounds)},
        };
        std::cout << result.dump() << '\n';
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
