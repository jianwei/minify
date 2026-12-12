#include "static_service.hpp"

#include "protocol.hpp"
#include "transform.hpp"

#include <algorithm>
#include <array>
#include <cerrno>
#include <ctime>
#include <fcntl.h>
#include <limits>
#include <sstream>
#include <string>
#include <string_view>
#include <sys/stat.h>
#include <unistd.h>
#include <unordered_set>
#include <utility>

namespace minify {
namespace {

constexpr std::string_view static_url = "/min/static/";
constexpr const char* cache_control = "max-age=31536000";
constexpr const char* not_found = "File not found";
constexpr const char* no_directory = "Directory is not writable.";
constexpr const char* disabled =
    "Minify static serving is not enabled. Set $min_enableStatic = true; in config.php";

enum class ParseFailure { NotFound, BadUrl };

std::string_view take(std::string_view& parts, char separator) {
    const auto end = parts.find(separator);
    const auto head = parts.substr(0, end);
    parts = end == std::string_view::npos ? std::string_view{} : parts.substr(end + 1);
    return head;
}

bool valid_generation(std::string_view value) {
    return !value.empty() && std::all_of(value.begin(), value.end(), [](char ch) {
        return ch >= '0' && ch <= '9';
    });
}

std::string static_location(std::string_view generation, std::string_view query) {
    auto location = std::string(static_url);
    location.append(generation).append("/").append(query);
    return location;
}

struct StaticRequest {
    std::string_view generation;
    std::string_view query;

    static StaticRequest parse(std::string_view target) {
        if (!target.starts_with(static_url)) {
            throw ParseFailure::NotFound;
        }
        target.remove_prefix(static_url.size());
        if (target.find('/') == std::string_view::npos) {
            throw ParseFailure::NotFound;
        }
        const auto generation = take(target, '/');
        if (!valid_generation(generation)) {
            throw ParseFailure::NotFound;
        }
        auto remaining = target;
        std::unordered_set<std::string_view> names;
        for (;;) {
            const bool more = remaining.find('&') != std::string_view::npos;
            auto field = take(remaining, '&');
            if (field.find('=') == std::string_view::npos) {
                throw ParseFailure::BadUrl;
            }
            const auto name = take(field, '=');
            if ((name != "f" && name != "b" && name != "g" && name != "z")
                || !names.insert(name).second
                || (name == "z" && field != ".css" && field != ".js")) {
                throw ParseFailure::BadUrl;
            }
            if (!more) {
                break;
            }
        }
        return {generation, target};
    }

    std::optional<Kind> requested_kind() const {
        if (query.ends_with(".js")) {
            return Kind::Js;
        }
        if (query.ends_with(".css")) {
            return Kind::Css;
        }
        return std::nullopt;
    }

    std::optional<std::string> canonical_location(std::string_view current, Kind kind) const {
        const auto extension = kind == Kind::Js ? ".js" : ".css";
        if (!query.ends_with(extension)) {
            return static_location(current, query) + "&z=" + extension;
        }
        if (generation != current) {
            return static_location(current, query);
        }
        return std::nullopt;
    }

    std::string cache_name() const {
        std::array<char, 64> hex{};
        static_cache_name(reinterpret_cast<const unsigned char*>(query.data()), query.size(), hex.data());
        return std::string(hex.data(), hex.size());
    }
};

std::optional<fs::path> generation_dir(const fs::path& root, std::string_view generation) {
    const auto path = root / generation;
    std::error_code error;
    if (!fs::is_directory(fs::symlink_status(path, error))) {
        return std::nullopt;
    }
    return path;
}

std::optional<std::string> current_generation(const fs::path& root) {
    std::optional<std::string> current;
    for (const auto& entry : fs::directory_iterator(root)) {
        const auto name = entry.path().filename().string();
        if (valid_generation(name) && fs::is_directory(entry.symlink_status()) && (!current || name < *current)) {
            current = name;
        }
    }
    return current;
}

std::optional<std::string> ensure_generation(const fs::path& root) {
    try {
        if (auto current = current_generation(root)) {
            return current;
        }
        fs::create_directory(root / std::to_string(std::max<std::time_t>(0, std::time(nullptr))));
        return current_generation(root);
    } catch (const fs::filesystem_error&) {
        return std::nullopt;
    }
}

bool contained(const fs::path& base, const fs::path& file) {
    auto part = file.begin();
    for (const auto& component : base) {
        if (part == file.end() || *part != component) {
            return false;
        }
        ++part;
    }
    return true;
}

std::optional<fs::path> file_within(const fs::path& directory, const fs::path& relative) {
    if (relative.is_absolute() || relative.native().find('\0') != std::string::npos) {
        return std::nullopt;
    }
    for (const auto& component : relative) {
        if (component.empty() || component == "." || component == "..") {
            return std::nullopt;
        }
    }
    std::error_code error;
    const auto base = fs::canonical(directory, error);
    if (error) {
        return std::nullopt;
    }
    const auto resolved = fs::canonical(base / relative, error);
    if (error || !contained(base, resolved) || !fs::is_regular_file(resolved, error)) {
        return std::nullopt;
    }
    return resolved;
}

std::optional<std::pair<Kind, fs::path>> load(const fs::path& root, const StaticRequest& request) {
    const auto kind = request.requested_kind();
    const auto directory = generation_dir(root, request.generation);
    if (!kind || !directory) {
        return std::nullopt;
    }
    if (auto found = file_within(*directory, fs::path(".rust") / request.cache_name())) {
        return std::pair{*kind, std::move(*found)};
    }
    if (auto found = file_within(*directory, fs::path(request.query))) {
        return std::pair{*kind, std::move(*found)};
    }
    return std::nullopt;
}

bool persist(const fs::path& root, std::string_view generation,
             std::string_view name, std::string_view content) {
    const auto base = generation_dir(root, generation);
    if (!base) {
        return false;
    }
    const auto directory = *base / ".rust";
    std::error_code error;
    fs::create_directory(directory, error);
    if (error || !fs::is_directory(fs::symlink_status(directory, error))) {
        return false;
    }
    auto temporary = (directory / ".tmp-XXXXXX").string();
    const auto descriptor = ::mkstemp(temporary.data());
    if (descriptor < 0) {
        return false;
    }
    while (!content.empty()) {
        const auto count = ::write(descriptor, content.data(), content.size());
        if (count < 0 && errno == EINTR) {
            continue;
        }
        if (count <= 0) {
            break;
        }
        content.remove_prefix(static_cast<std::size_t>(count));
    }
    const bool closed = ::close(descriptor) == 0;
    if (closed && content.empty()) {
        fs::rename(temporary, directory / name, error);
        if (!error) {
            return true;
        }
    }
    fs::remove(temporary, error);
    return false;
}

void plain(httplib::Response& response, int status, const char* text) {
    response.status = status;
    response.set_content(text, "text/html; charset=utf-8");
}

const char* mime(Kind kind) {
    return kind == Kind::Js ? "application/x-javascript;charset=utf-8" : "text/css;charset=utf-8";
}

void content(httplib::Response& response, Kind kind, std::string bytes) {
    response.status = 200;
    response.set_header("Cache-Control", cache_control);
    response.set_content(std::move(bytes), mime(kind));
}

void redirect(httplib::Response& response, const std::string& location, bool cache) {
    response.set_redirect(location, 301);
    if (response.status != 301) {
        plain(response, 400, "Bad URL");
    } else if (cache) {
        response.set_header("Cache-Control", cache_control);
    }
}

std::string_view trim(std::string_view value) {
    constexpr auto whitespace = " \t\r\n\v\f";
    const auto start = value.find_first_not_of(whitespace);
    if (start == std::string_view::npos) {
        return {};
    }
    return value.substr(start, value.find_last_not_of(whitespace) - start + 1);
}

bool fresh(const httplib::Request& request, std::string_view etag, std::time_t modified) {
    if (request.has_header("If-None-Match")) {
        const auto [first, last] = request.headers.equal_range("If-None-Match");
        for (auto match = first; match != last; ++match) {
            auto values = std::string_view(match->second);
            while (!values.empty()) {
                auto tag = trim(take(values, ','));
                if (tag == "*") {
                    return true;
                }
                if (tag.starts_with("W/")) {
                    tag.remove_prefix(2);
                }
                if (tag == etag) {
                    return true;
                }
            }
        }
        return false;
    }
    const auto timestamp = protocol::parse_http_date(request.get_header_value("If-Modified-Since"));
    return timestamp && *timestamp >= modified;
}

struct OpenedFile {
    int descriptor;
    ~OpenedFile() { if (descriptor >= 0) { ::close(descriptor); } }
};

std::int64_t modified_nanoseconds(const struct stat& metadata) {
#ifdef __APPLE__
    return metadata.st_mtimespec.tv_nsec;
#else
    return metadata.st_mtim.tv_nsec;
#endif
}

bool cached(const Config& cfg, const httplib::Request& request,
            httplib::Response& response, Kind kind, const fs::path& path) {
    const OpenedFile file{::open(path.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)};
    struct stat meta {};
    if (file.descriptor < 0 || ::fstat(file.descriptor, &meta) != 0
        || !S_ISREG(meta.st_mode) || meta.st_size < 0
        || static_cast<std::uintmax_t>(meta.st_size) > std::numeric_limits<std::size_t>::max()) {
        return false;
    }
    constexpr std::int64_t microseconds_per_second = 1'000'000;
    const auto mtime = std::clamp<std::time_t>(meta.st_mtime, 0, 253'402'300'799);
    const auto micros = mtime * microseconds_per_second
        + (meta.st_mtime >= 0 ? modified_nanoseconds(meta) / 1000 : 0);
    const bool encoded = !protocol::encoding(cfg, request).empty();
    std::ostringstream tag;
    tag << '"' << std::hex << meta.st_size << '-' << micros << (encoded ? "-gzip" : "") << '"';
    const auto etag = tag.str();
    const bool not_modified = fresh(request, etag, mtime);

    std::string bytes;
    if (!not_modified) {
        bytes.resize(static_cast<std::size_t>(meta.st_size));
        std::size_t read = 0;
        while (read < bytes.size()) {
            const auto count = ::read(file.descriptor, bytes.data() + read, bytes.size() - read);
            if (count < 0 && errno == EINTR) {
                continue;
            }
            if (count <= 0) {
                return false;
            }
            read += static_cast<std::size_t>(count);
        }
        if (encoded) {
            bytes = gzip(bytes, cfg.encode_level);
        }
    }

    response.set_header("Last-Modified", protocol::http_date(mtime));
    response.set_header("ETag", etag);
    if (cfg.encode_output) {
        response.set_header("Vary", "Accept-Encoding");
    }
    if (not_modified) {
        response.status = 304;
        response.set_header("Cache-Control", cache_control);
        response.body.clear();
        return true;
    }
    if (encoded) {
        response.set_header("Content-Encoding", "gzip");
    }
    response.set_header("Content-Length", std::to_string(bytes.size()));
    content(response, kind, std::move(bytes));
    return true;
}

} // namespace

void serve_static(const Config& cfg, const httplib::Request& request,
                  httplib::Response& response,
                  const std::function<std::string(Selection&)>& generate) {
    auto raw_query = std::string_view(request.target);
    if (take(raw_query, '?') == "/min/static") {
        std::string location(static_url);
        if (!raw_query.empty()) {
            location.append("?").append(raw_query);
        }
        redirect(response, location, false);
        return;
    }
    std::optional<StaticRequest> parsed;
    auto failure = ParseFailure::NotFound;
    try {
        parsed = StaticRequest::parse(request.target);
    } catch (ParseFailure type) {
        failure = type;
    }
    if (parsed) {
        if (auto entry = load(cfg.static_dir, *parsed)) {
            try {
                if (cached(cfg, request, response, entry->first, entry->second)) {
                    return;
                }
            } catch (const std::exception&) {
                plain(response, 500, "Internal Server Error");
                return;
            }
            plain(response, 500, "Internal Server Error");
            return;
        }
    }
    if (cfg.compat_only) {
        throw ResolveError::Compat;
    }
    if (!cfg.enable_static) {
        plain(response, 200, disabled);
        return;
    }
    if (!parsed) {
        if (failure == ParseFailure::BadUrl) {
            plain(response, 400, "Bad URL");
        } else {
            plain(response, 404, not_found);
        }
        return;
    }
    const auto generation = ensure_generation(cfg.static_dir);
    if (!generation) {
        plain(response, 500, no_directory);
        return;
    }
    Selection selection;
    try {
        selection = resolve(cfg, parsed->query, true);
    } catch (ResolveError error) {
        if (error == ResolveError::Compat) {
            throw;
        }
        plain(response, 404, not_found);
        return;
    }
    if (selection.missing) {
        plain(response, 400, "Bad URL: missing file");
        return;
    }
    if (const auto location = parsed->canonical_location(*generation, selection.kind)) {
        redirect(response, *location, true);
        return;
    }
    std::string bytes;
    try {
        bytes = generate(selection);
    } catch (ResolveError error) {
        if (error != ResolveError::BadRequest) throw;
        plain(response, 400, "Bad URL");
        return;
    }
    if (!persist(cfg.static_dir, *generation, parsed->cache_name(), bytes)) {
        plain(response, 500, no_directory);
        return;
    }
    content(response, selection.kind, std::move(bytes));
}

} // namespace minify
