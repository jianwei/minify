#include "minify.hpp"
#include <cstdlib>
#include <fstream>
#include <nlohmann/json.hpp>
#include <regex>

namespace minify {
Config Config::load() {
    Config cfg;
    if (const auto path = std::getenv("MINIFY_CONFIG")) {
        std::ifstream file(path);
        auto settings = nlohmann::json::parse(file);
        if (!settings.is_object())
            throw std::invalid_argument("配置必须是 JSON 对象");
        auto field = [&](const char *name, auto &value) {
            auto it = settings.find(name);
            if (it == settings.end())
                return;
            using T = std::remove_reference_t<decltype(value)>;
            if constexpr (std::is_integral_v<T> && !std::is_same_v<T, bool>) {
                if (!it->is_number_integer() || *it < std::numeric_limits<T>::min() ||
                    *it > std::numeric_limits<T>::max())
                    throw std::invalid_argument(name);
            }
            it->get_to(value);
            settings.erase(it);
        };
        if (settings.contains("no_min_pattern")) {
            if (settings.at("no_min_pattern").is_null())
                cfg.no_min_pattern.reset();
            else
                cfg.no_min_pattern = settings.at("no_min_pattern").get<std::string>();
            settings.erase("no_min_pattern");
        }
        if (settings.contains("compat_origin") && settings.at("compat_origin").is_null())
            settings.erase("compat_origin");
        field("listen", cfg.listen);
        field("doc_root", cfg.doc_root);
        field("cache_dir", cfg.cache_dir);
        field("static_dir", cfg.static_dir);
        field("allow_dirs", cfg.allow_dirs);
        field("symlinks", cfg.symlinks);
        field("groups", cfg.groups);
        field("groups_only", cfg.groups_only);
        field("enable_static", cfg.enable_static);
        field("enable_builder", cfg.enable_builder);
        field("builder_auth", cfg.builder_auth);
        field("allow_debug", cfg.allow_debug);
        field("concat_only", cfg.concat_only);
        field("uploader_hours_behind", cfg.uploader_hours_behind);
        field("rewrite_css_uris", cfg.rewrite_css_uris);
        field("bubble_css_imports", cfg.bubble_css_imports);
        field("max_age", cfg.max_age);
        field("encode_output", cfg.encode_output);
        field("encode_level", cfg.encode_level);
        field("is_public", cfg.is_public);
        field("invalidate", cfg.invalidate);
        field("charset", cfg.charset);
        field("compat_origin", cfg.compat_origin);
        field("compat_only", cfg.compat_only);
        field("workers", cfg.workers);
        field("memory_mib", cfg.memory_mib);
        field("disk_mib", cfg.disk_mib);
        field("shared_cache_dir", cfg.shared_cache_dir);
        if (!settings.empty())
            throw std::invalid_argument("未知配置字段 " + settings.begin().key());
    }
    if (auto env = std::getenv("MINIFY_DOC_ROOT"))
        cfg.doc_root = env;
    if (auto env = std::getenv("MINIFY_CACHE_DIR"))
        cfg.cache_dir = env;
    if (auto env = std::getenv("MINIFY_SHARED_CACHE"))
        cfg.shared_cache_dir = env;
    if (auto env = std::getenv("MINIFY_LISTEN"))
        cfg.listen = env;
    if (auto env = std::getenv("MINIFY_PHP_ORIGIN"))
        cfg.compat_origin = env;
    if (cfg.compat_origin.ends_with('/'))
        cfg.compat_origin.pop_back();
    if (!cfg.compat_origin.empty() &&
        !std::regex_match(cfg.compat_origin,
                          std::regex(R"(http://([a-zA-Z0-9_.-]+|\[[a-fA-F0-9:.]+\])(:[0-9]{1,5})?)")))
        throw std::invalid_argument("PHP 兼容地址只接受 http://host[:port]");
    if ((cfg.compat_only || cfg.enable_builder) && cfg.compat_origin.empty())
        throw std::invalid_argument("启用 Builder 或动态 PHP 配置需要 MINIFY_PHP_ORIGIN");
    if (cfg.workers < 1 || cfg.workers > 1024 || cfg.encode_level < 0 || cfg.encode_level > 9)
        throw std::invalid_argument("workers 或 encode_level 无效");
    if (cfg.max_age < 0 || cfg.max_age > 253402300799LL ||
        !std::all_of(cfg.charset.begin(), cfg.charset.end(),
                     [](unsigned char c) { return c >= 33 && c <= 126; }))
        throw std::invalid_argument("max_age 或 charset 无效");
    if (!fs::is_directory(cfg.doc_root) || (cfg.disk_mib && cfg.cache_dir.empty()))
        throw std::invalid_argument("资源或缓存目录无效");
    for (auto &[alias, path] : cfg.symlinks)
        if (!alias.starts_with("//") || !fs::is_directory(path))
            throw std::invalid_argument("目录映射无效");
    if (cfg.static_dir.empty())
        cfg.static_dir = cfg.doc_root / "min/static";
    if (cfg.no_min_pattern && *cfg.no_min_pattern != default_min_pattern &&
        (cfg.no_min_pattern->find('\0') != std::string::npos ||
         minify_pattern(cfg.no_min_pattern->c_str(), "") < 0))
        throw std::invalid_argument("no_min_pattern 无效");
    return cfg;
}

Config Config::snapshot() const {
    auto request = *this;
    request.doc_root = fs::canonical(doc_root);
    for (auto &[alias, path] : request.symlinks) {
        std::error_code ec;
        auto target = fs::canonical(path, ec);
        if (!ec)
            path = std::move(target);
    }
    return request;
}
} // namespace minify
