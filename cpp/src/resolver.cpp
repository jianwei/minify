#include "minify.hpp"

#include <algorithm>
#include <cstdint>
#include <fcntl.h>
#include <limits>
#include <optional>
#include <regex>
#include <string>
#include <string_view>
#include <sys/stat.h>
#include <unistd.h>
#include <unordered_set>
#include <utility>
#include <vector>

namespace minify {
namespace {

constexpr std::string_view default_min_pattern = R"((?i)[-.]min\.[a-z]+$)";

std::string_view trim_left(std::string_view value, char delimiter) {
    const auto start = value.find_first_not_of(delimiter);
    return start == std::string_view::npos ? std::string_view{} : value.substr(start);
}

std::optional<fs::path> relative_to(const fs::path& path, const fs::path& root) {
    if (root.empty()) {
        return std::nullopt;
    }
    auto item = path.begin();
    for (const auto& component : root) {
        if (item == path.end() || *item != component) {
            return std::nullopt;
        }
        ++item;
    }
    fs::path relative;
    for (; item != path.end(); ++item) {
        relative /= *item;
    }
    return relative;
}

std::string logical_from_relative(std::string_view value) {
    std::string result(1, '/');
    result.append(value);
    return result;
}

int hex_digit(char value) {
    if (value >= '0' && value <= '9') {
        return value - '0';
    }
    if (value >= 'a' && value <= 'f') {
        return value - 'a' + 10;
    }
    if (value >= 'A' && value <= 'F') {
        return value - 'A' + 10;
    }
    return -1;
}

std::string decode_form(std::string_view value) {
    std::string result;
    result.reserve(value.size());
    for (std::size_t index = 0; index < value.size(); ++index) {
        const char byte = value[index];
        if (byte == '+') {
            result.push_back(' ');
        } else if (byte == '%' && value.size() - index >= 3) {
            const int high = hex_digit(value[index + 1]);
            const int low = hex_digit(value[index + 2]);
            if (high == -1 || low == -1) {
                result.push_back(byte);
            } else {
                result.push_back(static_cast<char>(high * 16 + low));
                index += 2;
            }
        } else {
            result.push_back(byte);
        }
    }
    return result;
}

struct Params {
    std::optional<std::string> files;
    std::optional<std::string> base;
    std::optional<std::string> groups;
};

Params parse_params(std::string_view query) {
    Params result;
    std::size_t field_count = 0;
    constexpr std::size_t max_fields = 1000;
    while (!query.empty() && field_count < max_fields) {
        const auto next = query.find('&');
        const auto field = query.substr(0, next);
        query = next == std::string_view::npos ? std::string_view{} : query.substr(next + 1);
        if (field.empty()) {
            continue;
        }
        ++field_count;
        const auto equal = field.find('=');
        std::string key_storage = decode_form(field.substr(0, equal));
        auto key = trim_left(key_storage, ' ');
        const auto bracket = key.find('[');
        const bool array = bracket != std::string_view::npos && key.find(']', bracket + 1) != std::string_view::npos;
        if (array) {
            key = key.substr(0, bracket);
        }
        std::optional<std::string>* target = nullptr;
        if (key == "f") {
            target = &result.files;
        } else if (key == "b") {
            target = &result.base;
        } else if (key == "g") {
            target = &result.groups;
        }
        if (target) {
            auto value = array ? std::string("Array")
                               : decode_form(equal == std::string_view::npos ? std::string_view{} : field.substr(equal + 1));
            std::erase(value, '\0');
            *target = std::move(value);
        }
    }
    return result;
}

std::vector<std::string_view> unique_list(std::string_view list) {
    std::vector<std::string_view> values;
    std::unordered_set<std::string_view> seen;
    for (;;) {
        const auto comma = list.find(',');
        const auto value = list.substr(0, comma);
        if (!seen.insert(value).second) {
            throw ResolveError::BadRequest;
        }
        values.push_back(value);
        if (comma == std::string_view::npos) {
            return values;
        }
        list.remove_prefix(comma + 1);
    }
}

std::optional<Kind> kind_of(std::string_view extension) {
    if (extension == ".js") {
        return Kind::Js;
    }
    if (extension == ".css" || extension == ".less" || extension == ".sass" || extension == ".scss") {
        return Kind::Css;
    }
    return std::nullopt;
}

std::string_view source_extension(std::string_view name) {
    const auto dot = name.rfind('.');
    return dot == std::string_view::npos || dot == 0 ? std::string_view{} : name.substr(dot);
}

std::vector<std::string_view> explicit_files(std::string_view joined) {
    if (joined.find("//") != std::string_view::npos || joined.find('\\') != std::string_view::npos) {
        throw ResolveError::BadRequest;
    }
    const auto files = unique_list(joined);
    const auto extension = source_extension(files.front());
    if (!kind_of(extension) || std::any_of(files.begin(), files.end(), [&](auto name) {
            return source_extension(name) != extension;
        })) {
        throw ResolveError::BadRequest;
    }
    return files;
}

bool hidden_basename(const fs::path& path) {
    return path.filename().string().starts_with('.');
}

fs::path canonical_or_empty(const fs::path& path) {
    std::error_code error;
    auto result = fs::canonical(path, error);
    if (error) {
        return {};
    }
    return result;
}

using Candidate = std::pair<fs::path, std::string>;

struct Roots {
    fs::path document;
    std::vector<fs::path> allowed;
    std::vector<std::pair<std::string, fs::path>> aliases;

    explicit Roots(const Config& cfg) : document(canonical_or_empty(cfg.doc_root)) {
        if (document.empty()) {
            throw ResolveError::BadRequest;
        }
        for (const auto& [alias, target] : cfg.symlinks) {
            if (!alias.starts_with("//")) {
                continue;
            }
            auto suffix = std::string_view(alias).substr(2);
            while (suffix.ends_with('/')) {
                suffix.remove_suffix(1);
            }
            auto prefix = logical_from_relative(suffix);
            if (!suffix.empty()) {
                prefix += '/';
            }
            aliases.emplace_back(std::move(prefix), target);
        }
        if (cfg.allow_dirs.empty() && aliases.empty()) {
            allowed.push_back(document);
            return;
        }
        for (const auto& entry : cfg.allow_dirs) {
            const auto spelling = entry.string();
            const auto location = spelling.starts_with("//")
                ? document / fs::path(trim_left(std::string_view(spelling).substr(2), '/'))
                : entry;
            add_allowed(location);
        }
        for (const auto& [alias, target] : aliases) {
            add_allowed(target);
        }
    }

    void add_allowed(const fs::path& path) {
        auto normalized = canonical_or_empty(path);
        if (!normalized.empty()) {
            allowed.push_back(std::move(normalized));
        }
    }

    bool allows(const fs::path& path) const {
        return std::any_of(allowed.begin(), allowed.end(), [&](const auto& directory) {
            return relative_to(path, directory).has_value();
        });
    }

    fs::path web_file(std::string_view logical) const {
        for (const auto& [alias, target] : aliases) {
            if (logical.starts_with(alias)) {
                return target / fs::path(trim_left(logical.substr(alias.size()), '/'));
            }
        }
        return document / fs::path(trim_left(logical, '/'));
    }

    Candidate group_file(std::string_view file) const {
        if (file.starts_with("//")) {
            const auto relative = trim_left(file.substr(2), '/');
            return {document / fs::path(relative), logical_from_relative(relative)};
        }
        auto path = fs::path(file);
        const auto relative = relative_to(path, document);
        return {std::move(path), relative ? logical_from_relative(relative->generic_string()) : std::string(file)};
    }
};

std::optional<std::regex> compile_pattern(const Config& cfg) {
    if (!cfg.no_min_pattern || *cfg.no_min_pattern == default_min_pattern) {
        return std::nullopt;
    }
    auto expression = std::string_view(*cfg.no_min_pattern);
    auto flags = std::regex::ECMAScript;
    if (expression.starts_with("(?i)")) {
        expression.remove_prefix(4);
        flags |= std::regex::icase;
    }
    try {
        return std::regex(expression.begin(), expression.end(), flags);
    } catch (const std::regex_error&) {
        throw ResolveError::BadRequest;
    }
}

bool skip_minification(const Config& cfg, const std::optional<std::regex>& pattern, const fs::path& path) {
    if (!cfg.no_min_pattern) {
        return false;
    }
    const auto name = path.filename().string();
    if (pattern) {
        return std::regex_search(name, *pattern);
    }
    auto stem = path.stem().string();
    for (auto& ch : stem) {
        if (ch >= 'A' && ch <= 'Z') {
            ch = static_cast<char>(ch - 'A' + 'a');
        }
    }
    return stem.ends_with(".min") || stem.ends_with("-min");
}

std::int64_t adjusted_mtime(std::int64_t seconds, std::int64_t hours) {
    constexpr std::int64_t maximum = std::numeric_limits<std::int64_t>::max();
    constexpr std::int64_t seconds_per_hour = 3600;
    const auto time = std::max<std::int64_t>(0, seconds);
    if (hours > maximum / seconds_per_hour) {
        return maximum;
    }
    if (hours < -maximum / seconds_per_hour) {
        return 0;
    }
    const auto adjustment = hours * seconds_per_hour;
    if (adjustment > 0 && time > maximum - adjustment) {
        return maximum;
    }
    return std::max<std::int64_t>(0, time + adjustment);
}

std::optional<std::int64_t> readable_mtime(const fs::path& path) {
    struct stat before {};
    if (::lstat(path.c_str(), &before) != 0 || !S_ISREG(before.st_mode)) {
        return std::nullopt;
    }
    const int descriptor = ::open(path.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    if (descriptor < 0) {
        return std::nullopt;
    }
    struct stat opened {};
    const bool valid = ::fstat(descriptor, &opened) == 0 && S_ISREG(opened.st_mode)
        && opened.st_dev == before.st_dev && opened.st_ino == before.st_ino;
    ::close(descriptor);
    return valid ? std::optional<std::int64_t>(opened.st_mtime) : std::nullopt;
}

std::optional<std::pair<Source, Kind>> checked_source(
    const Config& cfg, const Roots& roots, Candidate candidate, const std::optional<std::regex>& pattern) {
    auto& [file, logical] = candidate;
    if (hidden_basename(file) || file.native().find('\0') != std::string::npos) {
        return std::nullopt;
    }
    auto path = canonical_or_empty(file);
    if (path.empty() || hidden_basename(path) || !roots.allows(path)) {
        return std::nullopt;
    }
    const auto kind = kind_of(path.extension().string());
    if (!kind) {
        return std::nullopt;
    }
    const auto mtime = readable_mtime(path);
    if (!mtime) {
        return std::nullopt;
    }
    const bool skip = skip_minification(cfg, pattern, path);
    const auto time = adjusted_mtime(*mtime, cfg.uploader_hours_behind);
    return std::pair{Source{std::move(path), std::move(logical), skip, time}, *kind};
}

std::vector<Candidate> select_candidates(const Config& cfg, const Roots& roots, const Params& params) {
    std::vector<Candidate> results;
    if (params.groups) {
        for (const auto group : unique_list(*params.groups)) {
            const auto entry = cfg.groups.find(std::string(group));
            if (entry == cfg.groups.end()) {
                throw ResolveError::BadRequest;
            }
            for (const auto& file : entry->second) {
                results.push_back(roots.group_file(file));
            }
        }
    }
    if (!cfg.groups_only && params.files) {
        const auto base = params.base.value_or("");
        if (params.base && (base.empty() || base == "." || base.starts_with('/') || base.ends_with('/')
                || base.find("..") != std::string::npos || base.find("//") != std::string::npos)) {
            throw ResolveError::BadRequest;
        }
        for (const auto file : explicit_files(*params.files)) {
            auto logical = base.empty() ? logical_from_relative(file) : logical_from_relative(base + '/' + std::string(file));
            auto path = roots.web_file(logical);
            results.emplace_back(std::move(path), std::move(logical));
        }
    }
    return results;
}

} // namespace

std::optional<std::string> query(std::string_view raw_target) {
    const auto separator = raw_target.find('?');
    const auto path = raw_target.substr(0, separator);
    if (path == "/min" || path == "/min/" || path == "/min/index.php") {
        return separator == std::string_view::npos ? std::string{} : std::string(raw_target.substr(separator + 1));
    }
    if (path.starts_with("/min/")) {
        const auto tail = path.substr(5);
        if (tail.starts_with("b=") || tail.starts_with("f=") || tail.starts_with("g=")) {
            return std::string(tail);
        }
    }
    return std::nullopt;
}

Selection resolve(const Config& cfg, std::string_view raw_query, bool static_request) {
    const auto params = parse_params(raw_query);
    if (!static_request && !params.groups) {
        if (!params.files) {
            throw ResolveError::Redirect;
        }
        if (params.files->empty() || *params.files == "0") {
            throw ResolveError::Empty;
        }
    }
    const Roots roots(cfg);
    const auto pattern = compile_pattern(cfg);
    auto candidates = select_candidates(cfg, roots, params);
    Selection selection{};
    selection.sources.reserve(candidates.size());
    bool mixed = false;
    for (auto& candidate : candidates) {
        auto found = checked_source(cfg, roots, std::move(candidate), pattern);
        if (!found) {
            if (selection.missing) {
                throw ResolveError::BadRequest;
            }
            selection.missing = true;
            continue;
        }
        auto& [source, kind] = *found;
        if (selection.sources.empty()) {
            selection.kind = kind;
        } else if (selection.kind != kind) {
            if (!static_request) {
                throw ResolveError::BadRequest;
            }
            mixed = true;
        }
        selection.mtime = std::max(selection.mtime, source.mtime);
        selection.sources.push_back(std::move(source));
    }
    if (selection.sources.empty()) {
        throw ResolveError::BadRequest;
    }
    if (mixed && !selection.missing) {
        throw ResolveError::Compat;
    }
    return selection;
}

std::string public_directory(const Config& cfg, const fs::path& file) {
    const auto directory = file.parent_path();
    for (const auto& [link, target] : cfg.symlinks) {
        if (link.starts_with("//")) {
            if (const auto suffix = relative_to(directory, target)) {
                auto name = (fs::path(trim_left(std::string_view(link).substr(2), '/')) / *suffix).generic_string();
                while (name.ends_with('/')) {
                    name.pop_back();
                }
                return name.empty() ? "/" : logical_from_relative(name) + '/';
            }
        }
    }
    if (const auto suffix = relative_to(directory, cfg.doc_root)) {
        return suffix->empty() ? "/" : logical_from_relative(suffix->generic_string()) + '/';
    }
    return {};
}

} // namespace minify
