#include "transform.hpp"
#include <array>
#include <climits>
#include <fcntl.h>
#include <nlohmann/json.hpp>
#include <sys/stat.h>
#include <unistd.h>
#include <zlib.h>

extern "C" int compile_minify_style(const char *, const char *,
                                    bool (*)(void *, const unsigned char *, size_t, uint64_t), void *);

namespace minify {
namespace {
constexpr std::string_view missing_text =
    "/* Minify: at least one missing file. See "
    "https://github.com/mrclay/minify/blob/master/docs/Debugging.wiki.md */\n";
constexpr std::string_view whitespace(" \t\r\n\v\0", 6);

struct Compiled {
    std::optional<std::string> body;
    uint64_t mtime = 0;
};
bool receive_style(void *context, const unsigned char *bytes, size_t size, uint64_t mtime) noexcept {
    auto &out = *static_cast<Compiled *>(context);
    try {
        out.body.emplace(reinterpret_cast<const char *>(bytes), size);
        out.mtime = mtime;
        return true;
    } catch (...) {
        return false;
    }
}

bool comment_open(std::string_view line, bool inside) {
    char quote = 0;
    for (size_t i = 0; i < line.size(); ++i) {
        const char c = line[i], next = i + 1 < line.size() ? line[i + 1] : 0;
        if (inside) {
            if (c == '*' && next == '/') {
                inside = false;
                ++i;
            }
        } else if (quote) {
            if (c == '\\')
                ++i;
            else if (c == quote)
                quote = 0;
        } else if (c == '/' && next == '/')
            break;
        else if (c == '/' && next == '*') {
            inside = true;
            ++i;
        } else if (c == '\'' || c == '"' || c == 0x60)
            quote = c;
    }
    return inside;
}

std::string number_lines(std::string_view text, std::string name) {
    for (auto &c : name)
        if (c == '\r' || c == '\n')
            c = ' ';
    for (size_t pos = 0; (pos = name.find("*/", pos)) != name.npos; pos += 3)
        name.insert(pos + 1, 1, ' ');
    auto width = std::to_string(1 + std::count(text.begin(), text.end(), '\n')).size();
    bool inside = false;
    std::string output;
    for (size_t i = 0;; ++i) {
        std::string close = inside ? "*|" : "*/";
        if (i % 50 == 0)
            output += "\n/* " + name + " " + close + "\n\n";
        auto end = text.find('\n');
        auto line = text.substr(0, end);
        line = line.substr(0, line.find_last_not_of(whitespace) + 1);
        auto number = std::to_string(i + 1);
        output += "/* " + number + std::string(width + 1 - number.size(), ' ') + close;
        if (!line.empty()) {
            output += ' ';
            output += line;
        }
        output += '\n';
        inside = comment_open(line, inside);
        if (end == text.npos)
            break;
        text.remove_prefix(end + 1);
    }
    return output;
}

std::string trimmed(std::string_view content) {
    auto start = content.find_first_not_of(whitespace);
    if (start == content.npos)
        return {};
    std::string value(content.substr(start, content.find_last_not_of(whitespace) + 1 - start));
    size_t offset = 0;
    for (size_t i = 0; i < value.size(); ++i)
        if (!(value[i] == '\r' && i + 1 < value.size() && value[i + 1] == '\n'))
            value[offset++] = value[i];
    value.resize(offset);
    return value;
}

std::string_view source_text(const std::optional<std::string> &data) {
    std::string_view text = data.value();
    if (text.starts_with("\xef\xbb\xbf"))
        text.remove_prefix(3);
    return text;
}

std::string scripts(const Config &cfg, const Selection &selection, const Inputs &inputs, bool debug) {
    std::string result;
    if (selection.missing)
        result = debug ? number_lines(missing_text, "id::missingFile") : trimmed(missing_text);
    const auto &sources = selection.sources;
    for (size_t i = 0; i < sources.size();) {
        if (i || selection.missing)
            result += "\n;";
        auto text = source_text(inputs[i]);
        if (debug) {
            result += number_lines(text, sources[i].path.filename().string());
            ++i;
            continue;
        }
        // PHP 对连续使用同一压缩策略的文件先拼接再压缩。
        bool skip = cfg.concat_only || sources[i].skip;
        std::string group;
        size_t end = i + 1;
        while (end < sources.size() && (cfg.concat_only || sources[end].skip) == skip) {
            if (end == i + 1)
                group = text;
            group += "\n;";
            group += source_text(inputs[end++]);
        }
        if (end != i + 1)
            text = group;
        result += skip ? trimmed(text) : minify_js(text);
        i = end;
    }
    return result;
}
} // namespace

Inputs prepare(const Config &cfg, Selection &selection) {
    std::string settings;
    Inputs inputs(selection.sources.size());
    if (selection.kind != Kind::Css)
        return inputs;
    for (size_t i = 0; i < selection.sources.size(); ++i) {
        auto &source = selection.sources[i];
        auto ext = source.path.extension().string();
        for (auto &c : ext)
            c = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
        if (ext != ".scss" && ext != ".sass" && ext != ".less")
            continue;
        Compiled style;
        if (settings.empty()) {
            nlohmann::json snapshot = {{"doc_root", cfg.doc_root}, {"allow_dirs", cfg.allow_dirs},
                                       {"symlinks", cfg.symlinks}, {"memory_mib", cfg.memory_mib},
                                       {"uploader_hours_behind", cfg.uploader_hours_behind}};
            if (!cfg.compat_origin.empty()) snapshot["compat_origin"] = cfg.compat_origin;
            settings = snapshot.dump();
        }
        int status = compile_minify_style(settings.c_str(), source.path.c_str(), receive_style, &style);
        if (status == 1)
            throw Unsupported("预处理器无法解析样式");
        if (status || !style.body)
            throw ResolveError::BadRequest;
        inputs[i] = std::move(style.body);
        source.mtime = std::max<int64_t>(source.mtime, style.mtime);
        selection.mtime = std::max(selection.mtime, source.mtime);
    }
    return inputs;
}

std::string read_file(const fs::path &path) {
    struct File {
        int fd;
        ~File() {
            if (fd >= 0)
                ::close(fd);
        }
    } file{::open(path.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)};
    struct stat info {};
    if (file.fd < 0 || ::fstat(file.fd, &info) != 0 || !S_ISREG(info.st_mode) || info.st_size < 0)
        throw std::runtime_error("源文件不可用");
    std::string data(static_cast<size_t>(info.st_size), '\0');
    size_t offset = 0;
    while (offset < data.size()) {
        auto n = ::read(file.fd, data.data() + offset, data.size() - offset);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0)
            throw std::runtime_error("读取时源文件发生变化");
        offset += n;
    }
    return data;
}

std::string gzip(std::string_view input, int level) {
    if (input.size() > UINT_MAX)
        throw std::length_error("输入超出 gzip 单次处理范围");
    z_stream stream{};
    if (deflateInit2(&stream, level, Z_DEFLATED, MAX_WBITS + 16, 8, Z_DEFAULT_STRATEGY) != Z_OK)
        throw std::runtime_error("初始化 gzip 失败");
    struct End {
        z_stream *stream;
        ~End() { deflateEnd(stream); }
    } end{&stream};
    auto bound = deflateBound(&stream, input.size());
    if (bound > UINT_MAX)
        throw std::length_error("输出超出 gzip 单次处理范围");
    std::string output(bound, '\0');
    stream.next_in = reinterpret_cast<Bytef *>(const_cast<char *>(input.data()));
    stream.avail_in = input.size();
    stream.next_out = reinterpret_cast<Bytef *>(output.data());
    stream.avail_out = output.size();
    if (deflate(&stream, Z_FINISH) != Z_STREAM_END)
        throw std::runtime_error("gzip 压缩失败");
    output.resize(stream.total_out);
    return output;
}

std::string combine(const Config &cfg, const Selection &selection, const Inputs &inputs, bool debug) {
    debug = debug && !cfg.concat_only;
    if (selection.kind == Kind::Js)
        return scripts(cfg, selection, inputs, debug);
    std::string output;
    if (selection.missing)
        output = debug             ? number_lines(missing_text, "id::missingFile")
                 : cfg.concat_only ? std::string(missing_text)
                                   : trimmed(missing_text);
    for (size_t i = 0; i < selection.sources.size(); ++i) {
        const auto &source = selection.sources[i];
        auto text = source_text(inputs[i]);
        std::string numbered;
        if (debug) {
            numbered = number_lines(text, source.path.filename().string());
            text = numbered;
        }
        auto directory = cfg.rewrite_css_uris ? public_directory(cfg, source.path) : std::string{};
        output +=
            transform_css(text, directory, cfg.concat_only || source.skip, cfg.rewrite_css_uris, debug);
    }
    return handle_imports(std::move(output), cfg.bubble_css_imports);
}
} // namespace minify
