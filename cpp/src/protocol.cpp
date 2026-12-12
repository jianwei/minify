#include "protocol.hpp"

#include <array>
#include <charconv>
#include <ctime>
#include <string>

namespace minify::protocol {
namespace {

constexpr int64_t long_max_age = 31'536'000;
constexpr int64_t last_http_date_second = 253'402'300'799;
constexpr std::string_view legacy_ie = "Mozilla/4.0 (compatible; MSIE ";
constexpr std::string_view debug_url =
    "https://github.com/mrclay/minify/blob/master/docs/Debugging.wiki.md";
constexpr std::string_view missing_spec_url =
    "https://github.com/mrclay/minify/blob/master/docs/CommonProblems.wiki.md#long-url-parameters-are-ignored";
constexpr const char* http_date_format = "%a, %d %b %Y %H:%M:%S GMT";
constexpr std::string_view whitespace = " \t\n\r\f\v";

std::string_view take(std::string_view& parts, char separator) {
    const auto end = parts.find(separator);
    const auto head = parts.substr(0, end);
    parts = end == std::string_view::npos ? std::string_view{} : parts.substr(end + 1);
    return head;
}

std::string_view trim(std::string_view text) {
    const auto begin = text.find_first_not_of(whitespace);
    return begin == std::string_view::npos
               ? std::string_view{}
               : text.substr(begin, text.find_last_not_of(whitespace) - begin + 1);
}

bool digit(char ch) {
    return ch >= '0' && ch <= '9';
}

char lower(char ch) {
    return ch >= 'A' && ch <= 'Z' ? static_cast<char>(ch - 'A' + 'a') : ch;
}

int hex(char ch) {
    if (digit(ch)) {
        return ch - '0';
    }
    ch = lower(ch);
    return ch >= 'a' && ch <= 'f' ? ch - 'a' + 10 : -1;
}

std::string decode(std::string_view text, bool form) {
    std::string decoded;
    decoded.reserve(text.size());
    for (std::size_t pos = 0; pos < text.size(); ++pos) {
        char next = text[pos];
        if (next == '%' && text.size() - pos >= 3) {
            const int high = hex(text[pos + 1]);
            const int low = hex(text[pos + 2]);
            if (high >= 0 && low >= 0) {
                next = static_cast<char>(16 * high + low);
                pos += 2;
            }
        } else if (form && next == '+') {
            next = ' ';
        }
        decoded.push_back(next);
    }
    return decoded;
}

bool has_query_key(std::string_view query, std::string_view name) {
    while (!query.empty()) {
        auto field = take(query, '&');
        const auto encoded_key = take(field, '=');
        const std::string decoded = decode(encoded_key, true);
        auto key = std::string_view(decoded).substr(0, decoded.find('\0'));
        const auto first = key.find_first_not_of(' ');
        if (first == std::string_view::npos) {
            continue;
        }
        key.remove_prefix(first);
        if (key == name) {
            return true;
        }
        if (key.starts_with(name)) {
            const auto suffix = key.substr(name.size());
            if (suffix.starts_with('[') && suffix.find(']') != std::string_view::npos) {
                return true;
            }
        }
    }
    return false;
}

bool numeric_version(std::string_view query) {
    for (std::size_t index = 1; index < query.size(); ++index) {
        if (query[index - 1] == '&' && digit(query[index])) {
            return true;
        }
    }
    return false;
}

bool buggy_ie(const httplib::Request& request) {
    const auto user_agent = request.get_header_value("User-Agent");
    if (!user_agent.starts_with(legacy_ie) || user_agent.find("Opera") != std::string::npos) {
        return false;
    }
    auto version = std::string_view(user_agent).substr(legacy_ie.size());
    version = version.substr(0, version.find_first_not_of("0123456789."));
    double value = 0;
    const auto parsed = std::from_chars(version.data(), version.data() + version.size(), value);
    if (parsed.ec != std::errc{} || parsed.ptr != version.data() + version.size()) {
        value = 0;
    }
    return value < 6.0 || (value == 6.0 && user_agent.find("SV1") == std::string::npos);
}

bool debug_pattern_matches(std::string_view pattern, std::string_view uri) {
    // PHP 查找不区分 ASCII 大小写的子串。星号之间的片段可依次选取最早出现位置。
    while (!pattern.empty()) {
        auto fragment = take(pattern, '*');
        if (fragment.empty()) {
            continue;
        }
        const auto match = std::search(uri.begin(), uri.end(), fragment.begin(), fragment.end(),
                                       [](char actual, char expected) {
                                           return expected == '?' || lower(actual) == lower(expected);
                                       });
        if (match == uri.end()) {
            return false;
        }
        uri.remove_prefix(static_cast<std::size_t>(match - uri.begin()) + fragment.size());
    }
    return true;
}

bool debug_cookie_matches(std::string_view encoded, std::string_view uri) {
    const auto decoded = decode(encoded, false);
    auto patterns = trim(decoded);
    while (!patterns.empty()) {
        const auto separator = patterns.find_first_of(whitespace);
        if (debug_pattern_matches(patterns.substr(0, separator), uri)) {
            return true;
        }
        if (separator == std::string_view::npos) {
            break;
        }
        patterns = trim(patterns.substr(separator + 1));
    }
    return false;
}

void field(httplib::Response& response, const std::string& key, const std::string& value) {
    response.headers.erase(key);
    response.set_header(key, value);
}

} // namespace

std::string http_date(int64_t seconds) {
    const auto timestamp = static_cast<std::time_t>(std::clamp(seconds, int64_t{0}, last_http_date_second));
    std::tm date{};
    std::array<char, 32> buffer{};
    if (!gmtime_r(&timestamp, &date)) {
        return {};
    }
    const auto length = std::strftime(buffer.data(), buffer.size(), http_date_format, &date);
    return std::string(buffer.data(), length);
}

std::optional<int64_t> parse_http_date(std::string_view raw_date) {
    const std::string source(trim(take(raw_date, ';')));
    constexpr const char* rfc850 = "%A, %d-%b-%y %H:%M:%S GMT";
    for (const auto* format : {http_date_format, rfc850, "%a %b %e %H:%M:%S %Y"}) {
        std::tm date{};
        const auto* end = strptime(source.c_str(), format, &date);
        if (!end || end != source.c_str() + source.size()) {
            continue;
        }
        if (format == rfc850 && date.tm_year == 69) {
            date.tm_year += 100;
        }
        const auto timestamp = timegm(&date);
        if (timestamp < 0 || timestamp > last_http_date_second) {
            continue;
        }
        std::array<char, 48> canonical{};
        const auto length = std::strftime(canonical.data(), canonical.size(), format, &date);
        if (std::string_view(canonical.data(), length) == source) {
            return static_cast<int64_t>(timestamp);
        }
    }
    return std::nullopt;
}

namespace {

std::string etag(const Config& config, int64_t mtime, bool gzip) {
    const char* scope = config.is_public ? "pub" : "pri";
    return std::string("\"") + scope + std::to_string(mtime) + (gzip ? ";gz\"" : "\"");
}

bool tag_matches(std::string_view candidate, std::string_view base) {
    if (candidate == base) {
        return true;
    }
    base.remove_suffix(1);
    if (!candidate.starts_with(base)) {
        return false;
    }
    candidate.remove_prefix(base.size());
    const auto word = [](char ch) {
        ch = lower(ch);
        return digit(ch) || (ch >= 'a' && ch <= 'z') || ch == '_';
    };
    return candidate.size() == 4 && candidate[0] == ';' && candidate[3] == '"'
           && word(candidate[1]) && word(candidate[2]);
}

std::optional<std::string> requested_tag(const httplib::Request& request, std::string_view base) {
    const auto tags = request.headers.equal_range("If-None-Match");
    for (auto it = tags.first; it != tags.second; ++it) {
        std::string_view candidates = it->second;
        while (!candidates.empty()) {
            const auto candidate = trim(take(candidates, ','));
            if (tag_matches(candidate, base)) {
                return std::string(candidate);
            }
        }
    }
    return std::nullopt;
}

void cache_headers(const Config& config, httplib::Response& response, std::string_view query,
                   int64_t mtime, bool debug, const std::string& tag) {
    const bool versioned = !debug && (has_query_key(query, "v") || numeric_version(query));
    const auto max_age = debug ? int64_t{0} : (versioned ? long_max_age : config.max_age);
    if (max_age > 0) {
        const auto now = std::clamp<int64_t>(std::time(nullptr), 0, last_http_date_second);
        field(response, "Expires", http_date(now + std::min(max_age, last_http_date_second - now)));
    }
    const char* scope = config.is_public ? "" : ", private";
    field(response, "Cache-Control", "max-age=" + std::to_string(max_age) + scope);
    field(response, "Last-Modified", http_date(mtime));
    field(response, "ETag", tag);
}

void html_error(httplib::Response& response, int status, std::string_view details,
                std::string_view url) {
    response.status = status;
    std::string message = "<h1>" + std::to_string(status) + " "
                          + httplib::status_message(status) + "</h1>";
    message.append(details);
    if (!url.empty()) {
        message.append("<p>Please see <a href='").append(url).append("'>")
            .append(url).append("</a>.</p>");
    }
    response.body = std::move(message);
    field(response, "Content-Type", "text/html; charset=utf-8");
}

} // namespace

bool debug(const Config& config, const httplib::Request& request, std::string_view query) {
    if (!config.allow_debug) {
        return false;
    }
    if (has_query_key(query, "debug")) {
        return true;
    }
    const auto all_cookies = request.headers.equal_range("Cookie");
    for (auto it = all_cookies.first; it != all_cookies.second; ++it) {
        std::string_view cookies = it->second;
        while (!cookies.empty()) {
            auto pair = trim(take(cookies, ';'));
            if (pair.find('=') != std::string_view::npos && take(pair, '=') == "minifyDebug") {
                return pair != "0" && debug_cookie_matches(pair, request.target);
            }
        }
    }
    return false;
}

std::string encoding(const Config& config, const httplib::Request& request) {
    if (!config.encode_output || buggy_ie(request)) {
        return {};
    }
    const auto encodings = request.headers.equal_range("Accept-Encoding");
    for (auto it = encodings.first; it != encodings.second; ++it) {
        std::string_view tokens = it->second;
        if (tokens.starts_with("gzip,") || tokens.starts_with("deflate, gzip,")) {
            return "gzip";
        }
        while (!tokens.empty()) {
            auto token = trim(take(tokens, ','));
            const bool x_gzip = token.starts_with("x-gzip");
            if (!x_gzip && !token.starts_with("gzip")) {
                continue;
            }
            token = trim(token.substr(x_gzip ? 6 : 4));
            if (token.empty()) {
                return x_gzip ? "x-gzip" : "gzip";
            }
            if (token.starts_with(';')) {
                const auto quality = trim(token.substr(1));
                if (quality.starts_with("q=0.") || quality.starts_with("q=1")) {
                    return x_gzip ? "x-gzip" : "gzip";
                }
            }
        }
    }
    return {};
}

bool conditional(const Config& config, const httplib::Request& request,
                 httplib::Response& response, std::string_view query,
                 int64_t mtime, bool debug) {
    if (debug || config.invalidate
        || (!request.has_header("If-None-Match") && !request.has_header("If-Modified-Since"))) {
        return false;
    }
    const auto base = etag(config, mtime, false);
    const auto match = requested_tag(request, base);
    if (!match) {
        const auto since = parse_http_date(request.get_header_value("If-Modified-Since"));
        if (!since || *since < mtime) {
            return false;
        }
    }
    response.status = 304;
    response.body.clear();
    cache_headers(config, response, query, mtime, false, match ? *match : base);
    if (!encoding(config, request).empty()) {
        field(response, "Vary", "Accept-Encoding");
    }
    return true;
}

void respond(const Config& config, const httplib::Request& request,
             httplib::Response& response, std::string_view query, Kind kind,
             int64_t mtime, bool debug, std::string body) {
    if (conditional(config, request, response, query, mtime, debug)) {
        return;
    }
    const auto selected = encoding(config, request);
    cache_headers(config, response, query, mtime, debug, etag(config, mtime, !selected.empty()));
    std::string type = kind == Kind::Js ? "application/x-javascript" : "text/css";
    if (!config.charset.empty()) {
        type.append("; charset=").append(config.charset);
    }
    field(response, "Content-Type", type);
    field(response, "Content-Length", std::to_string(body.size()));
    if (config.encode_output && !buggy_ie(request)) {
        field(response, "Vary", "Accept-Encoding");
    }
    if (!selected.empty()) {
        field(response, "Content-Encoding", selected);
    }
    response.status = 200;
    response.body = std::move(body);
}

void error(httplib::Response& response, int status) {
    html_error(response, status, {}, status == 400 || status == 500 ? debug_url : std::string_view{});
}

void no_sources(httplib::Response& response) {
    html_error(response, 400, R"(<p>No "f" or "g" parameters were detected.</p>)", missing_spec_url);
}

void redirect(httplib::Response& response, std::string location) {
    response.status = 302;
    response.body.clear();
    field(response, "Location", location);
}

} // namespace minify::protocol
