#include "static_service.hpp"

#include <cstdlib>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <zlib.h>

namespace {

namespace fs = minify::fs;
using minify::ResolveError;

void require(bool condition, std::string_view message) {
    if (!condition) {
        throw std::runtime_error(std::string(message));
    }
}

struct Fixture {
    fs::path root;
    minify::Config config;

    Fixture() {
        auto name = (fs::temp_directory_path() / "minify-static-cpp-XXXXXX").string();
        require(::mkdtemp(name.data()) != nullptr, "无法创建测试目录");
        root = fs::canonical(name);
        config.doc_root = root / "site";
        config.static_dir = root / "static";
        config.enable_static = true;
        fs::create_directories(config.static_dir / "123");
        put(config.doc_root / "js/a.js", "var current = 1;");
        put(config.doc_root / "js/b.js", "var next = 2;");
        put(config.doc_root / "css/base.css", "body {margin: 0;}");
    }

    ~Fixture() {
        std::error_code error;
        fs::remove_all(root, error);
    }

    static void put(const fs::path& path, std::string_view content) {
        fs::create_directories(path.parent_path());
        std::ofstream out(path, std::ios::binary);
        out << content;
        require(out.good(), "无法写入测试文件");
    }
};

httplib::Request get(std::string target) {
    httplib::Request request;
    request.method = "GET";
    request.path = target.substr(0, target.find('?'));
    request.target = std::move(target);
    return request;
}

std::string no_generate(minify::Selection&) {
    throw std::runtime_error("该请求不应生成资源");
}

httplib::Response serve(const Fixture& fixture, std::string target) {
    httplib::Response response;
    minify::serve_static(fixture.config, get(std::move(target)), response, no_generate);
    return response;
}

void directory_redirect_and_encoded_lists() {
    const Fixture fixture;
    const auto bare = serve(fixture, "/min/static?g=common%2Cnext");
    require(bare.status == 301 && bare.get_header_value("Location") == "/min/static/?g=common%2Cnext",
        "裸静态目录重定向保留原查询串");
    const auto old = serve(fixture, "/min/static/42/f=a.js%2Cb.js&b=js");
    const auto target = old.get_header_value("Location");
    require(old.status == 301 && target == "/min/static/123/f=a.js%2Cb.js&b=js&z=.js",
        "过期目录重定向保留编码与参数顺序");

    httplib::Response generated;
    minify::serve_static(fixture.config, get(target), generated, [](auto& selection) {
        require(selection.sources.size() == 2, "资源数量未保留");
        require(selection.sources[0].logical == "/js/a.js" && selection.sources[1].logical == "/js/b.js",
            "资源顺序未保留");
        return "var current=1;var next=2;";
    });
    require(generated.status == 200 && generated.get_header_value("Cache-Control") == "max-age=31536000",
        "首次静态生成");
    auto cached = serve(fixture, target);
    require(cached.status == 200 && cached.body == generated.body, "命中 .rust 静态产物");
    require(cached.get_header_value("Content-Type") == "application/x-javascript;charset=utf-8",
        "静态 JS 类型");
}

void cached_legacy_artifact_supports_gzip_and_conditional_requests() {
    Fixture fixture;
    fixture.config.enable_static = false;
    fixture.config.compat_only = true;
    const std::string payload = "var legacy = true;";
    Fixture::put(fixture.config.static_dir / "123/f=legacy.js", payload);
    auto request = get("/min/static/123/f=legacy.js");
    request.set_header("Accept-Encoding", "gzip");
    httplib::Response compressed;
    minify::serve_static(fixture.config, request, compressed, no_generate);
    require(compressed.status == 200 && compressed.get_header_value("Content-Encoding") == "gzip",
        "旧 PHP 文件支持 gzip");
    require(compressed.get_header_value("Vary") == "Accept-Encoding", "编码协商响应头");
    require(compressed.get_header_value("Content-Length") == std::to_string(compressed.body.size()),
        "编码响应长度");

    z_stream stream{};
    stream.next_in = reinterpret_cast<Bytef*>(compressed.body.data());
    stream.avail_in = static_cast<uInt>(compressed.body.size());
    std::string output(128, '\0');
    stream.next_out = reinterpret_cast<Bytef*>(output.data());
    stream.avail_out = static_cast<uInt>(output.size());
    require(inflateInit2(&stream, MAX_WBITS + 16) == Z_OK, "无法初始化 gzip 读取");
    const auto inflated = inflate(&stream, Z_FINISH);
    const auto output_size = stream.total_out;
    inflateEnd(&stream);
    require(inflated == Z_STREAM_END && output.substr(0, output_size) == payload, "解码得到旧产物");

    request.set_header("If-None-Match", compressed.get_header_value("ETag"));
    httplib::Response matched;
    minify::serve_static(fixture.config, request, matched, no_generate);
    require(matched.status == 304 && matched.body.empty(), "缓存验证返回无正文 304");
}

void rejects_invalid_params_and_reuses_compatibility_boundary() {
    Fixture fixture;
    fixture.config.groups["mixed"] = {"//js/a.js", "//css/base.css"};
    require(serve(fixture, "/min/static/123/f=js/a.js&f=js/b.js").status == 400, "静态拒绝重复参数");
    require(serve(fixture, "/min/static/123/f=js/a.js,js/missing.js").status == 400, "缺失样本详情");
    require(serve(fixture, "/min/static/123/f=js/missing.js").status == 404, "完全找不到静态资源");
    bool fallback = false;
    try {
        static_cast<void>(serve(fixture, "/min/static/123/g=mixed&z=.js"));
    } catch (ResolveError error) {
        fallback = error == ResolveError::Compat;
    }
    require(fallback, "混合分组交给旧 PHP");

    bool failed = false;
    httplib::Response response;
    try {
        minify::serve_static(fixture.config, get("/min/static/123/f=js/a.js"), response,
            [](auto&) -> std::string { throw minify::Unsupported("无法压缩"); });
    } catch (const minify::Unsupported&) {
        failed = true;
    }
    require(failed, "保留生成错误供上层处理");
    httplib::Response denied;
    minify::serve_static(fixture.config, get("/min/static/123/f=js/a.js"), denied,
        [](auto&) -> std::string { throw ResolveError::BadRequest; });
    require(denied.status == 400 && denied.body == "Bad URL", "拒绝静态样式依赖时使用静态错误正文");
    require(fs::is_empty(fixture.config.static_dir / "123"), "生成失败未写入静态文件");
}

} // namespace

int main() {
    try {
        directory_redirect_and_encoded_lists();
        cached_legacy_artifact_supports_gzip_and_conditional_requests();
        rejects_invalid_params_and_reuses_compatibility_boundary();
        std::cout << "C++ 静态服务用例全部通过\n";
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    } catch (ResolveError error) {
        std::cerr << "意外静态请求错误 " << static_cast<int>(error) << '\n';
        return 1;
    }
}
