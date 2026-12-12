#include "minify.hpp"

#include <cstdlib>
#include <iostream>
#include <string>
#include <string_view>

namespace {

void expect(std::string_view description, std::string_view actual, std::string_view expected) {
    if (actual == expected) return;
    std::cerr << description << "\n期望 " << expected << "\n实际 " << actual << '\n';
    std::exit(EXIT_FAILURE);
}

void test_urls() {
    expect(
        "普通 CSS 的相对路径、查询串、片段和引号",
        minify::transform_css(
            R"css(.x { background: URL( "../image one.svg?scale=a/../b#mask" /* label */ ); content: "url(example)"; })css",
            "/assets/a/", false, true, false),
        R"css(.x{background:url("/assets/image one.svg?scale=a/../b#mask");content:"url(example)"})css");
    expect(
        "绝对、片段和 data 地址",
        minify::transform_css(
            R"css(.x { clip-path:url(#one); src:url('/font.woff'); background:url(data:image/x,a/*b*/); mask:url(//cdn.test/icon.svg) })css",
            "", false, true, false),
        R"css(.x{clip-path:url(#one);src:url('/font.woff');background:url(data:image/x,a/*b*/);mask:url(//cdn.test/icon.svg)})css");
    expect("地址所在目录需加引号",
           minify::transform_css(".x{background:url(icon.svg)}", "/some dir/", false, true, false),
           R"css(.x{background:url("/some dir/icon.svg")})css");
    expect("转义的 URL 函数名能识别",
           minify::transform_css(R"css(.x { background: u\72 l(./icon.svg); })css", "/styles/", false, true,
                                 false),
           ".x{background:url(/styles/icon.svg)}");
}

void test_skip_rewrite_and_debug() {
    expect("已有压缩 CSS 只删除字符集及改写路径",
           minify::transform_css(R"css(@charset "UTF-8"; .x { background: url(./icon.svg); })css", "/styles/",
                                 true, true, false),
           ".x { background: url(/styles/icon.svg); }");
    expect("调试 CSS 保留原字符集和空白",
           minify::transform_css(R"css(@charset "UTF-8"; .x { background: url(icon.svg); })css", "/styles/",
                                 false, true, true),
           R"css(@charset "UTF-8"; .x { background: url(/styles/icon.svg); })css");
    expect("禁用重写保留相对地址",
           minify::transform_css(".x{ background:url(../icon.svg); }", "", false, false, false),
           ".x{background:url(../icon.svg)}");
    expect("带引号的 import URL 仍用原语法",
           minify::transform_css(R"css(@IMPORT "light fonts.css?q=a/../b#fragment" print;)css", "/static/",
                                 true, true, false),
           R"css(@IMPORT "/static/light fonts.css?q=a/../b#fragment" print;)css");
}

void test_declaration_semantics() {
    expect("后代伪类和规则顺序",
           minify::transform_css(
               ".a :hover, .b  { color : red; color: blue; } .c { a :hover { color: green; } }", "/", false,
               true, false),
           ".a :hover,.b{color:red;color:blue}.c{a :hover{color:green}}");
    expect(
        "calc 和自定义变量保留有效的内部空白",
        minify::transform_css(
            R"css(.x { --data:  calc(20% + 3px)   ; --literal: { key: "text };" }; width: calc(100% - 2px); content: "a  b"; })css",
            "/", false, true, false),
        R"css(.x{--data:  calc(20% + 3px)   ;--literal: { key: "text };" };width:calc(100% - 2px);content:"a  b"})css");
    expect("注释作为分隔符且许可证注释保留",
           minify::transform_css("/*! license */ .a/**/.b { color: red/* split */blue }", "/", false, true,
                                 false),
           "/*! license */ .a/**/.b{color:red/**/blue}");
    expect("转义选择器字符不是语法分隔符",
           minify::transform_css(R"css(.a\{ .b{color:#123})css", "/", false, true, false),
           R"css(.a\{ .b{color:#123})css");
    expect("自定义变量中的 @charset 字样只是值",
           minify::transform_css(R"css(.x { --word: @charset "x"; content: "@charset y"; })css", "/", false,
                                 true, false),
           R"css(.x{--word: @charset "x";content:"@charset y"})css");
}

void test_imports() {
    const std::string original =
        R"css(.x{content:"@import 'fake.css';"}/* @import 'comment.css'; */@import "a;i.css" supports(display: flex);@IMPORT 'z.css' print;)css";
    const auto warning = minify::handle_imports(original, false);
    expect("迟到 import 警示但不重排", warning,
           "/* See https://github.com/mrclay/minify/blob/master/docs/CommonProblems.wiki.md"
           "#imports-can-appear-in-invalid-locations-in-combined-css-files */\n" +
               original);
    expect(
        "前置真实 import 保持原次序", minify::handle_imports(original, true),
        R"css(@import "a;i.css" supports(display: flex);@IMPORT 'z.css' print;.x{content:"@import 'fake.css';"}/* @import 'comment.css'; */)css");
    expect("已有 import 在规则之前维持内容", minify::handle_imports("@import 'a.css';.x{color:red}", false),
           "@import 'a.css';.x{color:red}");
}

void test_unsupported_references() {
    for (const auto input : {R"css(.a{src:url(icon.svg)})css", R"css(.a{src:url(icon\ name.svg)})css"}) {
        try {
            const auto public_dir =
                std::string_view(input).find('\\') != std::string_view::npos ? "/assets/" : "";
            (void)minify::transform_css(input, public_dir, false, true, false);
        } catch (const minify::Unsupported &) {
            continue;
        }
        expect("缺少公开目录或相对 URI 带转义时显式失败", "成功", "失败");
    }
}

} // namespace

int main() {
    test_urls();
    test_skip_rewrite_and_debug();
    test_declaration_semantics();
    test_imports();
    test_unsupported_references();
    std::cout << "C++ CSS 语义和兼容测试通过\n";
}
