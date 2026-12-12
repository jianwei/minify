#include "protocol.hpp"

#include <iostream>
#include <string>

namespace {

using minify::Config;
using minify::Kind;
namespace protocol = minify::protocol;
constexpr int64_t mtime = 1'711'111'111;

void expect(bool result, const char* description) {
    if (!result) {
        throw std::runtime_error(description);
    }
}

httplib::Response render(const Config& config, const httplib::Request& request,
                         std::string_view query, bool debug = false) {
    httplib::Response response;
    protocol::respond(config, request, response, query, Kind::Js, mtime, debug, "var x=1;");
    return response;
}

void caches_versioned_urls_for_one_year() {
    const Config config;
    for (const auto& [query, cache_control] : {
             std::pair{"f=a.js", "max-age=1800"},
             std::pair{"f=a.js&123abc", "max-age=31536000"},
             std::pair{"f=a.js&v=", "max-age=31536000"},
             std::pair{"f=a.js&%76%5B%5D=next", "max-age=31536000"},
             std::pair{"f=a.js%26123", "max-age=1800"}}) {
        const auto response = render(config, {}, query);
        expect(response.status == 200, "正常资源应返回 200");
        expect(response.get_header_value("Cache-Control") == cache_control, "版本缓存时间错误");
        expect(response.get_header_value("Content-Type") == "application/x-javascript; charset=utf-8",
               "JS MIME 类型错误");
        expect(response.get_header_value("Content-Length") == "8", "响应体长度错误");
    }
}

void handles_gzip_alias_and_old_ie() {
    const Config config;
    for (const auto& [requested, expected] : {
             std::pair{"gzip;q=0, deflate", ""},
             std::pair{"deflate", ""},
             std::pair{"gzip, br", "gzip"},
             std::pair{"compress, x-gzip;q=0.5", "x-gzip"}}) {
        httplib::Request request;
        request.set_header("Accept-Encoding", requested);
        const auto response = render(config, request, "f=a.js");
        expect(response.get_header_value("Content-Encoding") == expected, "压缩编码协商不匹配");
    }
    httplib::Request request;
    request.set_header("Accept-Encoding", "gzip");
    request.set_header("User-Agent", "Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)");
    const auto response = render(config, request, "f=a.js");
    expect(!response.has_header("Content-Encoding") && !response.has_header("Vary"),
           "旧 IE 应禁用 gzip 检测和 Vary");
    request.headers.erase("User-Agent");
    request.set_header("User-Agent", "Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1; SV1)");
    expect(protocol::encoding(config, request) == "gzip", "补丁后的 IE6 应允许 gzip");
}

void condition_uses_cross_encoding_etag_and_legacy_dates() {
    const Config config;
    httplib::Request request;
    request.set_header("If-None-Match", "\"other\", \"pub1711111111;gz\"");
    auto response = render(config, request, "f=a.js");
    expect(response.status == 304 && response.body.empty(), "跨编码 ETag 应产生无正文的 304");
    expect(response.get_header_value("ETag") == "\"pub1711111111;gz\"", "304 应回显匹配 ETag");
    expect(!response.has_header("Vary") && !response.has_header("Content-Length"),
           "未压缩 304 内部状态应省略正文和编码头");

    request.headers.erase("If-None-Match");
    request.set_header("If-None-Match", "\"other\"");
    request.set_header("Accept-Encoding", "gzip");
    // 使用服务实际生成的 RFC-1123 日期，再检查旧浏览器附加段。
    const auto generated = render(config, {}, "f=a.js");
    request.set_header("If-Modified-Since", generated.get_header_value("Last-Modified") + "; length=8");
    response = render(config, request, "f=a.js");
    expect(response.status == 304 && response.body.empty(), "旧浏览器日期附加段应被接受");
    expect(response.get_header_value("ETag") == "\"pub1711111111\"", "日期命中应回显普通 ETag");
    expect(response.get_header_value("Vary") == "Accept-Encoding", "gzip 条件请求应保留 Vary");

    request.headers.erase("If-Modified-Since");
    request.set_header("If-Modified-Since", "Sunday, 06-Nov-39 08:49:37 GMT");
    expect(render(config, request, "f=a.js").status == 304, "RFC-850 日期应可匹配");
    request.headers.erase("If-Modified-Since");
    request.set_header("If-Modified-Since", "Sun Nov  6 08:49:37 2039");
    expect(render(config, request, "f=a.js").status == 304, "asctime 日期应可匹配");
    request.headers.erase("If-Modified-Since");
    request.set_header("If-Modified-Since", "wrong date");
    expect(render(config, request, "f=a.js").status == 200, "损坏条件日期应返回完整正文");
}

void debug_honors_cookie_wildcards_and_disables_conditional_response() {
    Config config;
    httplib::Request request;
    request.target = "/min/?f=ASSETS/a.js";
    request.set_header("Cookie", "other=1; minifyDebug=nope%20f%3Dassets%2F%3F.js");
    request.set_header("If-None-Match", "\"pub1711111111\"");
    expect(!protocol::debug(config, request, "f=a.js&debug"), "未开启时调试参数应忽略");
    config.allow_debug = true;
    expect(protocol::debug(config, request, "f=a.js"), "调试 Cookie 应支持子串和忽略大小写");
    request.target = "/min/?f=ASSETS/ab.js";
    expect(!protocol::debug(config, request, "f=a.js"), "问号只能匹配一字节");
    expect(protocol::debug(config, request, "f=a.js&debug"), "调试参数应在启用时生效");
    const auto response = render(config, request, "f=a.js&debug&1", true);
    expect(response.status == 200 && response.get_header_value("Cache-Control") == "max-age=0",
           "调试模式应返回完整正文，缓存时间为 0");
    expect(!response.has_header("Expires"), "调试模式不应设置远期过期时间");
}

void preserves_legacy_error_details() {
    httplib::Response response;
    protocol::no_sources(response);
    expect(response.status == 400 && response.body.find("No \"f\" or \"g\"") != std::string::npos,
           "空资源请求应包含原诊断提示");
    response = httplib::Response{};
    protocol::error(response, 500);
    expect(response.status == 500 && response.body.find("Debugging.wiki.md") != std::string::npos,
           "生成失败应包含原帮助链接");
    response = httplib::Response{};
    protocol::redirect(response, "builder/");
    expect(response.status == 302 && response.get_header_value("Location") == "builder/",
           "裸地址跳转应保留相对位置");
}

} // namespace

int main() {
    try {
        caches_versioned_urls_for_one_year();
        handles_gzip_alias_and_old_ie();
        condition_uses_cross_encoding_etag_and_legacy_dates();
        debug_honors_cookie_wildcards_and_disables_conditional_response();
        preserves_legacy_error_details();
        std::cout << "通过 5 项 HTTP 协议测试\n";
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
