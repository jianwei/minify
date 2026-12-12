#include "minify.hpp"

#include <cstdlib>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

namespace {
using minify::Kind;
using minify::ResolveError;
namespace fs = minify::fs;

void require(bool condition, std::string_view message) {
    if (!condition) {
        throw std::runtime_error(std::string(message));
    }
}

struct Fixture {
    fs::path temporary;
    minify::Config cfg;

    Fixture() {
        auto name = (fs::temp_directory_path() / "minify-resolver-XXXXXX").string();
        require(::mkdtemp(name.data()) != nullptr, "无法创建测试目录");
        temporary = fs::canonical(name);
        cfg.doc_root = temporary / "web";
        put("js/a.js", "window.value = 1;");
        put("js/b.js", "window.value += 1;");
        put("js/c-MIN.js", "window.value+=1;");
        put("js/中文 + %.js", "window.value += 2;");
        put("css/base.css", "body { color: red; }");
        put("css/theme.less", "@color: red; .card { color: @color; }");
        put("css/theme.scss", "$color: red; .card { color: $color; }");
        put("css/theme.sass", "$color: red\n.card\n  color: $color\n");
    }

    ~Fixture() {
        std::error_code error;
        fs::remove_all(temporary, error);
    }

    void put(const fs::path& file, std::string_view body) const {
        const auto path = cfg.doc_root / file;
        fs::create_directories(path.parent_path());
        std::ofstream output(path, std::ios::binary);
        output << body;
        require(output.good(), "无法写入测试资源");
    }
};

void expect_error(const minify::Config& cfg, std::string_view query,
                  ResolveError expected, bool static_request = false) {
    try {
        static_cast<void>(minify::resolve(cfg, query, static_request));
    } catch (ResolveError error) {
        require(error == expected, std::string("错误类型不符 ") + std::string(query));
        return;
    }
    throw std::runtime_error(std::string("应该拒绝查询 ") + std::string(query));
}

void url_forms() {
    require(minify::query("/min/?f=js/a.js&20261212") == "f=js/a.js&20261212", "保留数字版本号");
    require(minify::query("/min/index.php?g=shell") == "g=shell", "显式 PHP 入口兼容");
    require(
        minify::query("/min/b=js&f=a.js%2Cb.js&987?f=d.css") == "b=js&f=a.js%2Cb.js&987",
        "旧路径参数优先并保持编码"
    );
    require(!minify::query("/min/builder/"), "Builder 交给独立入口");
}

void order_and_minification() {
    Fixture fixture;
    auto& cfg = fixture.cfg;
    cfg.groups["shell"] = {"//js/b.js", "//js/a.js"};
    const auto bundle = minify::resolve(cfg, "g=shell&b=js&f=c-MIN.js");
    require(bundle.kind == Kind::Js, "合并类型为 JavaScript");
    require(bundle.sources.size() == 3, "来源数量");
    require(bundle.sources[0].logical == "/js/b.js", "分组资源第一个");
    require(bundle.sources[1].logical == "/js/a.js", "分组资源第二个");
    require(bundle.sources[2].logical == "/js/c-MIN.js", "显式资源最后一个");
    require(!bundle.sources[1].skip && bundle.sources[2].skip, "已有压缩文件保留");
    cfg.no_min_pattern = R"((?i)^a[.]js$)";
    require(minify::resolve(cfg, "f=js/a.js").sources[0].skip, "自定义免压缩规则");
    cfg.no_min_pattern = R"((?i:[-.]min\.[a-z]+)$)";
    require(minify::resolve(cfg, "f=js/c-MIN.js").sources[0].skip, "内联忽略大小写分组");
    cfg.no_min_pattern.reset();
    require(!minify::resolve(cfg, "f=js/c-MIN.js").sources[0].skip, "关闭免压缩规则");
    cfg.groups_only = true;
    require(minify::resolve(cfg, "g=shell&f=invalid").sources.size() == 2, "仅分组配置忽略文件列表");
}

void decoded_paths_and_preferences() {
    const Fixture fixture;
    const auto bundle = minify::resolve(fixture.cfg,
        "b=js&f=a.js&f=%E4%B8%AD%E6%96%87%20%2B%20%25.js");
    require(bundle.sources.size() == 1 && bundle.sources[0].logical == "/js/中文 + %.js",
        "重复参数保留最后值并正确解码文件名");
    expect_error(fixture.cfg, "b=js", ResolveError::Redirect);
    expect_error(fixture.cfg, "f=", ResolveError::Empty);
    expect_error(fixture.cfg, "f=0", ResolveError::Empty);
    expect_error(fixture.cfg, "f[]=js/a.js", ResolveError::BadRequest);
}

void validation_and_missing_files() {
    Fixture fixture;
    auto& cfg = fixture.cfg;
    cfg.groups["shell"] = {"//js/a.js"};
    for (const auto raw : {"g=shell,shell", "g=unknown", "b=js&f=a.js,a.js",
             "f=js/a.js,css/base.css", "g=shell&f=css/base.css", "b=/js&f=a.js"}) {
        expect_error(cfg, raw, ResolveError::BadRequest);
    }
    const auto one_missing = minify::resolve(cfg, "b=js&f=missing.js,a.js");
    require(one_missing.missing && one_missing.sources.size() == 1, "仅缺失一个仍保留有效文件与警告");
    expect_error(cfg, "b=js&f=missing.js,missing2.js,a.js", ResolveError::BadRequest);
    expect_error(cfg, "f=js/missing.js", ResolveError::BadRequest);
    cfg.groups["mixed"] = {"//js/a.js", "//css/base.css"};
    expect_error(cfg, "g=mixed", ResolveError::Compat, true);
    cfg.groups["partial_mixed"] = {"//js/a.js", "//css/base.css", "//css/missing.css"};
    require(minify::resolve(cfg, "g=partial_mixed", true).missing, "静态入口保留缺失文件优先级");
}

void directories_and_css() {
    Fixture fixture;
    auto& cfg = fixture.cfg;
    cfg.allow_dirs = {"//js", "//css"};
    const auto sibling = cfg.doc_root / "js-private";
    fs::create_directories(sibling);
    fixture.put("js-private/private.js", "var fixture = true;");
    fs::create_symlink(sibling / "private.js", cfg.doc_root / "js/linked.js");
    expect_error(cfg, "f=js/linked.js", ResolveError::BadRequest);
    expect_error(cfg, "f=js-private/private.js", ResolveError::BadRequest);

    const auto shared = fixture.temporary / "shared";
    fs::create_directories(shared);
    fixture.put(shared / "asset.css", ".icon { width: 1em; }");
    cfg.symlinks["//assets/vendor"] = shared;
    const auto sources = minify::resolve(cfg, "f=css/base.css,assets/vendor/asset.css");
    require(sources.kind == Kind::Css && sources.sources.size() == 2, "CSS 合并识别别名");
    require(sources.sources[1].path == shared / "asset.css", "别名对应真实文件");
    require(minify::public_directory(cfg, sources.sources[0].path) == "/css/", "资源根目录映射");
    require(minify::public_directory(cfg, sources.sources[1].path) == "/assets/vendor/", "别名目录映射");
    require(minify::public_directory(cfg, cfg.doc_root / "root.css") == "/", "根目录资源映射");
    require(minify::public_directory(cfg, sibling.parent_path().parent_path() / "asset.css").empty(),
        "无法映射的目录为空");
    for (const auto extension : {"less", "scss", "sass"}) {
        const auto raw = std::string("f=css/theme.") + extension;
        require(minify::resolve(cfg, raw).kind == Kind::Css, "样式预处理文件归类为 CSS");
    }
}

} // namespace

int main() {
    try {
        url_forms();
        order_and_minification();
        decoded_paths_and_preferences();
        validation_and_missing_files();
        directories_and_css();
        std::cout << "C++ 资源解析用例全部通过\n";
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    } catch (ResolveError error) {
        std::cerr << "意外的资源解析错误 " << static_cast<int>(error) << '\n';
        return 1;
    }
}
