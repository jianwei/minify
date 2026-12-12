#include "transform.hpp"
#include <cassert>
#include <zlib.h>

using namespace minify;

// T01，P0，合并合同。内存样本模拟带 BOM、尾注释、已压缩文件和缺失提示，
// 校验文件边界、顺序、调试行号与仅拼接选项。无持久化数据。
void scripts() {
    Selection entries{{{"/doc/a.js","/a.js"}, {"/doc/b.min.js","/b.min.js",true},
                       {"/doc/c.js","/c.js"}}};
    Inputs inputs={"\xef\xbb\xbfvar a = 1; // end\r\n", "  var b = 2;\r\n", "var c = 3;"};
    Config cfg;
    assert(combine(cfg,entries,inputs,false)=="var a=1;\n;var b = 2;\n;var c=3;");
    entries.missing=true;
    auto text=combine(cfg,entries,inputs,false);
    assert(text.starts_with("/* Minify: at least one missing file."));
    assert(text.ends_with("*/\n;var a=1;\n;var b = 2;\n;var c=3;"));
    entries.missing=false;
    cfg.concat_only=true;
    assert(combine(cfg,entries,inputs,true)=="var a = 1; // end\n\n;  var b = 2;\n\n;var c = 3;");
    cfg.concat_only=false;
    inputs[0]="/* hello\nopen\n*/";
    auto numbered=combine(cfg,entries,inputs,true);
    assert(numbered.starts_with("\n/* a.js */\n\n/* 1 */ /* hello\n/* 2 *| open\n/* 3 *| */\n"));
    assert(numbered.find("/doc/")==text.npos);
}

// T02，P0，CSS 资源按各自目录改写。重复执行不得改变原输入。
void styles() {
    Config cfg;
    cfg.doc_root="/doc";
    Selection css{{{"/doc/a/c.css","/a/c.css"},{"/doc/b/d.css","/b/d.css"}},Kind::Css};
    Inputs inputs={".c { background: url(pic.jpg); }",".d { background: url(pic.jpg); }"};
    auto text=combine(cfg,css,inputs,false);
    assert(text.find("/a/pic.jpg")<text.find("/b/pic.jpg"));
    assert(text.find("/b/pic.jpg")!=text.npos);
    cfg.rewrite_css_uris=false;
    assert(combine(cfg,css,inputs,false).find("/b/pic.jpg")==text.npos);
    // 受信任分组允许根外文件。只有相对 URL 必须具备可映射的公开目录。
    cfg.rewrite_css_uris=true;
    cfg.doc_root="/another";
    Inputs absolute={".x{color:red}",".y{background:url(/icon.svg)}"};
    assert(combine(cfg,css,absolute,false).find("/icon.svg")!=text.npos);
    try {
        combine(cfg,css,inputs,false);
        assert(false);
    } catch(const Unsupported&) {}
}

// T03，P0，空正文、零字节和重复内容均需生成可完整解码的 gzip 流。
void encoding() {
    for(auto& value:{std::string{},std::string("a\0b",3),std::string(130000,'a')}) {
        for(auto level:{0,1,9}) {
            auto bytes=gzip(value,level);
            std::string decoded(value.size()+1,0);
            z_stream stream{};
            assert(inflateInit2(&stream,MAX_WBITS+16)==Z_OK);
            stream.next_in=reinterpret_cast<Bytef*>(bytes.data());
            stream.avail_in=bytes.size();
            stream.next_out=reinterpret_cast<Bytef*>(decoded.data());
            stream.avail_out=decoded.size();
            assert(inflate(&stream,Z_FINISH)==Z_STREAM_END);
            decoded.resize(stream.total_out);
            assert(decoded==value);
            assert(inflateEnd(&stream)==Z_OK);
        }
    }
}

int main() {
    scripts();
    styles();
    encoding();
}
