#include "minify.hpp"

#include <iostream>
#include <string_view>

namespace {
void equal(std::string_view name, std::string_view original, std::string_view expected)
{
    const auto result = minify::minify_js(original);
    if (result != expected) {
        std::cerr << name << "\n预期 " << expected << "\n实际 " << result << '\n';
        throw std::runtime_error("JavaScript 压缩验证失败");
    }
}
} // namespace

int main()
{
    equal("保留全局名称并剔除普通注释", "/* comment */ var counter  = 1; counter ++ ;",
          "var counter=1;counter++;");
    equal("加减和自增自减保持独立", "a + ++b; c - --d; x + +y; n - -v;",
          "a+ ++b;c- --d;x+ +y;n- -v;");
    equal("区分正则和除法", R"(var test = /[\/"']/g; a = x / 2; a = x / /b/.source.length;)",
          R"(var test=/[\/"']/g;a=x/2;a=x/ /b/.source.length;)");
    equal("控制语句之后允许正则", R"(if (ready) /a  b/.test(value); obj.if() / x / y;)",
          R"(if(ready)/a  b/.test(value);obj.if()/x/y;)");
    equal("换行注释保留自动分号插入", "function f() { return /* x\n y */ 42; } a\n ++b;",
          "function f(){return\n42;}a\n++b;");
    equal("有标签的跳转之后保留正则及换行", "loop: while (x) { break loop\n/re  g/.test(x); }",
          "loop:while(x){break loop\n/re  g/.test(x);}");
    equal("Unicode 行终止符保留自动分号插入", "function f(){return\xe2\x80\xa8" "42;}",
          "function f(){return\n42;}");
    equal("保留许可证及旧 IE 条件注释", "/*! license */ /*@cc_on @*/ var value = 1;",
          "/*! license */ /*@cc_on @*/var value=1;");
    equal("合并分隔符避免吞掉下个文件", "var x = 1 // last line\n;(function () { x++; })();",
          "var x=1;(function(){x++;})();");
    equal("嵌套模板与字面量文本原样输出",
          R"(var html = `before ${tag`v ${ /[}]/.test(x) ? "}" : "{" }`} after`;)",
          R"(var html=`before ${tag`v ${ /[}]/.test(x) ? "}" : "{" }`} after`;)");
    equal("数字和成员访问保持词法边界", "var x = 1 .toString(); var y = 1e+2 + .5;",
          "var x=1 .toString();var y=1e+2+.5;");
    equal("歧义斜线保留原文", "if (flag) { step(); } /  a/.test(value);",
          "if (flag) { step(); } /  a/.test(value);");
    equal("HTML 注释保留原文", "  <!-- x\nvar y = 2;\n--> y",
          "  <!-- x\nvar y = 2;\n--> y");
    equal("旧 UTF-16 转义原样保留", R"(var raw = '\ud800';)", R"(var raw='\ud800';)");
    equal("保留哈希行", "#!/bin/node\n  var x = 1;", "#!/bin/node\nvar x=1;");
    try {
        static_cast<void>(minify::minify_js("var value = 'without closing quote"));
        throw std::runtime_error("未闭合字面量应交给兼容处理");
    } catch (const minify::Unsupported&) {
    }
}
