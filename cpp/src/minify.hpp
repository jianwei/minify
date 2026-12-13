#pragma once
#include <algorithm>
#include <cstdint>
#include <filesystem>
#include <map>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

extern "C" int minify_pattern(const char* pattern, const char* name);

namespace minify {
inline constexpr std::string_view default_min_pattern = R"((?i)[-.]min\.[a-z]+$)";
namespace fs = std::filesystem;

struct Config {
    std::string listen = "0.0.0.0:8080";
    fs::path doc_root = "/var/www/html";
    fs::path cache_dir = "/opt/tuniu/minify_cache";
    fs::path static_dir;
    std::vector<fs::path> allow_dirs;
    std::map<std::string, fs::path> symlinks;
    std::map<std::string, std::vector<std::string>> groups;
    bool groups_only = false, enable_static = false, enable_builder = false;
    bool builder_auth = true, allow_debug = false, concat_only = false;
    std::optional<std::string> no_min_pattern{default_min_pattern};
    int64_t uploader_hours_behind = 0;
    bool rewrite_css_uris = true, bubble_css_imports = false;
    int64_t max_age = 1800;
    bool encode_output = true;
    int encode_level = 9;
    bool is_public = true, invalidate = false;
    std::string charset = "utf-8", compat_origin;
    bool compat_only = false;
    unsigned workers = std::max(1u, std::thread::hardware_concurrency());
    uint64_t memory_mib = 64, disk_mib = 1024;
    fs::path shared_cache_dir;

    static Config load();
    Config snapshot() const;
};

enum class Kind { Js, Css };
enum class ResolveError { Redirect, Empty, BadRequest, Compat };
struct Unsupported : std::runtime_error { using std::runtime_error::runtime_error; };

struct Source {
    fs::path path;
    std::string logical;
    bool skip = false;
    int64_t mtime = 0;
    uint64_t device = 0;
    uint64_t inode = 0;
    uint64_t size = 0;
    int64_t ctime = 0;
};
struct Selection {
    std::vector<Source> sources;
    Kind kind = Kind::Js;
    bool missing = false;
    int64_t mtime = 0;
};

std::optional<std::string> query(std::string_view raw_target);
Selection resolve(const Config& cfg, std::string_view query, bool static_request = false);
std::string public_directory(const Config& cfg, const fs::path& file);
std::string minify_js(std::string_view text);
std::string transform_css(std::string_view text, std::string_view public_dir, bool skip, bool rewrite, bool debug);
std::string handle_imports(std::string css, bool bubble);
} // namespace minify
