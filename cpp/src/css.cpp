#include "minify.hpp"

#include <array>
#include <cstddef>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace minify {
namespace {

constexpr std::string_view import_warning =
    "/* See https://github.com/mrclay/minify/blob/master/docs/CommonProblems.wiki.md"
    "#imports-can-appear-in-invalid-locations-in-combined-css-files */\n";

constexpr bool whitespace(char c) { return c == ' ' || c == '\t' || c == '\r' || c == '\n' || c == '\f'; }

constexpr bool alpha(char c) { return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z'); }

constexpr bool digit(char c) { return c >= '0' && c <= '9'; }

constexpr bool name_char(char c) {
    return alpha(c) || digit(c) || c == '-' || c == '_' || static_cast<unsigned char>(c) >= 128;
}

constexpr char lowercase(char c) { return (c >= 'A' && c <= 'Z') ? static_cast<char>(c + ('a' - 'A')) : c; }

constexpr int hex_value(char c) {
    if (digit(c)) return c - '0';
    c = lowercase(c);
    return c >= 'a' && c <= 'f' ? c - 'a' + 10 : -1;
}

struct Escape {
    std::size_t end;
    unsigned int value;
};

Escape escape_at(std::string_view css, std::size_t at) {
    if (++at == css.size()) return {at, 0};
    const auto first = at;
    unsigned int value = 0;
    while (at < css.size() && at - first < 6 && hex_value(css[at]) >= 0) {
        value = value * 16 + static_cast<unsigned int>(hex_value(css[at++]));
    }
    if (at == first) {
        const auto current = static_cast<unsigned char>(css[at++]);
        if (current == '\r' && at < css.size() && css[at] == '\n') ++at;
        return {at, current};
    }
    if (at < css.size() && whitespace(css[at])) {
        if (css[at++] == '\r' && at < css.size() && css[at] == '\n') ++at;
    }
    return {at, value};
}

bool equals_word(std::string_view raw, std::string_view word) {
    if (raw.size() < word.size()) return false;
    std::size_t pos = 0;
    for (const char c : word) {
        if (pos == raw.size()) return false;
        if (raw[pos] == '\\') {
            const auto escaped = escape_at(raw, pos);
            if (escaped.value > 127 || lowercase(static_cast<char>(escaped.value)) != c) return false;
            pos = escaped.end;
        } else if (lowercase(raw[pos++]) != c) {
            return false;
        }
    }
    return pos == raw.size();
}

enum class TokenKind { Space, Comment, String, Word, At, Url, Mark };

struct Token {
    TokenKind kind;
    std::size_t start, end;

    std::string_view view(std::string_view css) const { return css.substr(start, end - start); }
};

struct Reference {
    std::size_t start, end, closing;
    char quote;
};

std::size_t skip_space(std::string_view css, std::size_t pos) {
    while (pos < css.size() && whitespace(css[pos]))
        ++pos;
    return pos;
}

std::size_t skip_trivia(std::string_view css, std::size_t pos) {
    while (pos < css.size()) {
        pos = skip_space(css, pos);
        if (!css.substr(pos).starts_with("/*")) break;
        const auto end = css.find("*/", pos + 2);
        if (end == css.npos) return css.size();
        pos = end + 2;
    }
    return pos;
}

std::size_t string_end(std::string_view css, std::size_t pos) {
    const char quote = css[pos++];
    while (pos < css.size()) {
        if (css[pos] == '\\') {
            pos = escape_at(css, pos).end;
        } else if (css[pos++] == quote) {
            break;
        }
    }
    return pos;
}

std::optional<Reference> url_reference(std::string_view css, std::size_t open) {
    const auto start = skip_space(css, open + 1);
    if (start == css.size()) return std::nullopt;
    if (css[start] == '\'' || css[start] == '"') {
        const auto end = string_end(css, start);
        const auto close = skip_trivia(css, end);
        if (close < css.size() && css[close] == ')') {
            return Reference{start + 1, end - 1, close, css[start]};
        }
        return std::nullopt;
    }
    auto pos = start;
    while (pos < css.size() && css[pos] != ')') {
        if (whitespace(css[pos])) {
            const auto close = skip_space(css, pos);
            if (close < css.size() && css[close] == ')') return Reference{start, pos, close, 0};
            return std::nullopt;
        }
        if (css[pos] == '\'' || css[pos] == '"' || css[pos] == '(') return std::nullopt;
        pos = css[pos] == '\\' ? escape_at(css, pos).end : pos + 1;
    }
    if (pos < css.size()) return Reference{start, pos, pos, 0};
    return std::nullopt;
}

Token scan(std::string_view css, std::size_t start) {
    const char c = css[start];
    if (whitespace(c)) return {TokenKind::Space, start, skip_space(css, start + 1)};
    if (c == '"' || c == '\'') return {TokenKind::String, start, string_end(css, start)};
    if (c == '/' && start + 1 < css.size() && css[start + 1] == '*') {
        const auto end = css.find("*/", start + 2);
        return {TokenKind::Comment, start, end == css.npos ? css.size() : end + 2};
    }
    if (name_char(c) || c == '\\' || c == '@') {
        auto end = start + static_cast<std::size_t>(c == '@');
        while (end < css.size() && (name_char(css[end]) || css[end] == '\\')) {
            end = css[end] == '\\' ? escape_at(css, end).end : end + 1;
        }
        if (c == '@') return {TokenKind::At, start, end};
        if (end < css.size() && css[end] == '(' && equals_word(css.substr(start, end - start), "url")) {
            if (const auto ref = url_reference(css, end)) return {TokenKind::Url, start, ref->closing + 1};
        }
        return {TokenKind::Word, start, end};
    }
    return {TokenKind::Mark, start, start + 1};
}

bool is_at(std::string_view css, const Token &token, std::string_view name) {
    return token.kind == TokenKind::At && equals_word(token.view(css).substr(1), name);
}

// 跳过函数、字符串、属性选择器以及自定义属性内的字面块。
std::size_t statement_end(std::string_view css, std::size_t pos, bool literal_blocks = false) {
    std::size_t parentheses = 0, brackets = 0, blocks = 0;
    while (pos < css.size()) {
        const auto token = scan(css, pos);
        if (token.kind == TokenKind::Mark) {
            switch (css[pos]) {
            case '(':
                ++parentheses;
                break;
            case ')':
                if (parentheses) --parentheses;
                break;
            case '[':
                ++brackets;
                break;
            case ']':
                if (brackets) --brackets;
                break;
            default:
                if (parentheses || brackets) break;
                if (css[pos] == '{' && literal_blocks) {
                    ++blocks;
                } else if (css[pos] == '}' && blocks) {
                    --blocks;
                } else if (!blocks && (css[pos] == ';' || css[pos] == '{' || css[pos] == '}')) {
                    return pos;
                }
            }
        }
        pos = token.end;
    }
    return pos;
}

bool has_scheme(std::string_view value) {
    if (value.empty() || !alpha(value.front())) return false;
    for (const char c : value.substr(1)) {
        if (c == ':') return true;
        if (!(alpha(c) || digit(c) || c == '+' || c == '-' || c == '.')) return false;
    }
    return false;
}

std::string root_relative(std::string_view dir, std::string_view reference) {
    const auto suffix_at = reference.find_first_of("?#");
    std::string path;
    path.reserve(dir.size() + reference.size());
    path.append(dir);
    path.append(reference.substr(0, suffix_at));
    if (path.find("./") != path.npos) {
        std::vector<std::size_t> boundaries;
        std::size_t read = 0, write = 0;
        while (read < path.size()) {
            const auto slash = path.find('/', read);
            const auto end = slash == path.npos ? path.size() : slash;
            const auto part = std::string_view(path).substr(read, end - read);
            if (slash != path.npos && part == ".") {
                read = slash + 1;
                continue;
            }
            if (slash != path.npos && part == ".." && boundaries.size() > 1) {
                write = boundaries.back();
                boundaries.pop_back();
            } else {
                boundaries.push_back(write);
                const auto count = end - read + static_cast<std::size_t>(slash != path.npos);
                for (std::size_t i = 0; i < count; ++i)
                    path[write++] = path[read + i];
            }
            read = slash == path.npos ? path.size() : slash + 1;
        }
        path.resize(write);
    }
    if (suffix_at != reference.npos) path.append(reference.substr(suffix_at));
    return path;
}

void write_reference(std::string &out, std::string_view value, char quote) {
    const auto needs_quote = [](char c) {
        return whitespace(c) || c == '(' || c == ')' || c == '\'' || c == '"' || c == '\\' ||
               static_cast<unsigned char>(c) < 32 || c == 127;
    };
    bool added_quote = false;
    if (!quote) {
        for (const char c : value) {
            if (needs_quote(c)) {
                quote = '"';
                added_quote = true;
                out += quote;
                break;
            }
        }
    }
    constexpr std::string_view hex = "0123456789abcdef";
    for (const char c : value) {
        const auto byte = static_cast<unsigned char>(c);
        if (byte < 32 || byte == 127) {
            out += '\\';
            out += hex[byte >> 4];
            out += hex[byte & 15U];
            out += ' ';
        } else {
            if (c == quote || c == '\\') out += '\\';
            out += c;
        }
    }
    if (added_quote) out += quote;
}

std::optional<Reference> find_reference(std::string_view css, const Token &token) {
    if (token.kind == TokenKind::Url) {
        auto open = token.start;
        while (css[open] != '(')
            open = css[open] == '\\' ? escape_at(css, open).end : open + 1;
        return url_reference(css, open);
    }
    if (!is_at(css, token, "import")) return std::nullopt;
    const auto from = skip_trivia(css, token.end);
    if (from == css.size() || (css[from] != '"' && css[from] != '\'')) return std::nullopt;
    const auto to = string_end(css, from);
    if (to < from + 2 || css[to - 1] != css[from]) return std::nullopt;
    return Reference{from + 1, to - 1, to, css[from]};
}

std::string rewrite_stylesheet(std::string_view css, std::string_view dir, bool rewrite, bool charset) {
    if ((!charset || css.find('@') == css.npos) && (!rewrite || css.find_first_of("uU@\\") == css.npos))
        return std::string(css);
    std::string output;
    std::size_t copied = 0, depth = 0, parentheses = 0, brackets = 0;
    for (std::size_t pos = 0; pos < css.size();) {
        const auto token = scan(css, pos);
        pos = token.end;
        if (token.kind == TokenKind::Mark) {
            switch (css[token.start]) {
            case '(':
                ++parentheses;
                break;
            case ')':
                if (parentheses) --parentheses;
                break;
            case '[':
                ++brackets;
                break;
            case ']':
                if (brackets) --brackets;
                break;
            case '{':
                if (!parentheses && !brackets) ++depth;
                break;
            case '}':
                if (!parentheses && !brackets && depth) --depth;
                break;
            default:
                break;
            }
        }
        const bool root = !depth && !parentheses && !brackets;
        if (charset && root && is_at(css, token, "charset")) {
            const auto end = statement_end(css, pos);
            if (end < css.size() && css[end] == ';') {
                if (output.capacity() < css.size()) output.reserve(css.size());
                output.append(css.substr(copied, token.start - copied));
                copied = pos = skip_space(css, end + 1);
            }
        } else if (rewrite && (root || token.kind == TokenKind::Url)) {
            const auto ref = find_reference(css, token);
            if (!ref) continue;
            const auto value = css.substr(ref->start, ref->end - ref->start);
            if (value.empty() || value.front() == '/' || value.front() == '#' || has_scheme(value)) continue;
            if (value.find('\\') != value.npos) throw Unsupported("CSS 中的相对地址包含转义");
            if (dir.empty()) throw Unsupported("无法确定 CSS 的公开目录");
            if (output.capacity() < css.size()) output.reserve(css.size());
            output.append(css.substr(copied, ref->start - copied));
            write_reference(output, root_relative(dir, value), ref->quote);
            copied = ref->end;
        }
    }
    output.append(css.substr(copied));
    return output;
}

bool tight(char c) { return c == '{' || c == '}' || c == ';' || c == ','; }

bool keep_comment(std::string_view text) {
    return text.starts_with("/*!") || text.find('\\') != text.npos || !text.ends_with("*/");
}

class Writer {
  public:
    explicit Writer(std::string &output) : output_(output) {}

    void append(Token token, std::string_view css, bool structured) {
        const auto raw = token.view(css);
        if (token.kind == TokenKind::Space) {
            space_ = true;
            return;
        }
        if (token.kind == TokenKind::Comment && !keep_comment(raw)) {
            comment_ = true;
            return;
        }
        const bool tight_current = structured && token.kind == TokenKind::Mark && tight(raw.front());
        const bool clear_space = structured && (tight_current || tight_previous_);
        if (!output_.empty() && !clear_space) {
            if (space_)
                output_ += ' ';
            else if (comment_)
                output_ += "/**/";
        }
        reset();
        tight_previous_ = tight_current;
        if (token.kind == TokenKind::Url) {
            const auto reference = find_reference(css, token);
            if (!reference) {
                output_.append(raw);
                return;
            }
            output_.append("url(");
            if (reference->quote) output_ += reference->quote;
            output_.append(css.substr(reference->start, reference->end - reference->start));
            if (reference->quote) output_ += reference->quote;
            output_ += ')';
        } else {
            output_.append(raw);
        }
    }

    void reset() { space_ = comment_ = tight_previous_ = false; }

  private:
    std::string &output_;
    bool space_ = false;
    bool comment_ = false;
    bool tight_previous_ = false;
};

void append_value(std::string &out, std::string_view value) {
    Writer writer(out);
    std::size_t pos = 0;
    while (pos < value.size()) {
        const auto token = scan(value, pos);
        writer.append(token, value, false);
        pos = token.end;
    }
}

std::optional<std::size_t> declaration(std::string_view css, Token property, std::string &out) {
    if (property.kind != TokenKind::Word) return std::nullopt;
    const auto name = property.view(css);
    if (digit(name.front())) return std::nullopt;
    const auto colon = skip_trivia(css, property.end);
    if (colon == css.size() || css[colon] != ':') return std::nullopt;
    const bool custom = name.starts_with("--") || name.find('\\') != name.npos;
    const auto ending = statement_end(css, colon + 1, custom);
    if (ending < css.size() && css[ending] == '{') return std::nullopt;
    out.append(css.substr(property.start, property.end - property.start));
    out += ':';
    if (custom) {
        out.append(css.substr(colon + 1, ending - colon - 1));
    } else {
        const auto from = skip_space(css, colon + 1);
        append_value(out, css.substr(from, ending - from));
    }
    if (ending < css.size() && css[ending] == ';') {
        // 自定义属性的末尾空白属于值本身。
        const auto next = skip_space(css, ending + 1);
        if (custom || next == css.size() || css[next] != '}') out += ';';
        return ending + 1;
    }
    return ending;
}

std::string compact(std::string_view css) {
    std::string output;
    output.reserve(css.size());
    Writer writer(output);
    std::size_t depth = 0, parentheses = 0, brackets = 0;
    bool at_start = true;
    for (std::size_t pos = 0; pos < css.size();) {
        const auto token = scan(css, pos);
        pos = token.end;
        const bool outside_group = !parentheses && !brackets;
        if (depth && at_start && outside_group) {
            if (const auto end = declaration(css, token, output)) {
                writer.reset();
                pos = *end;
                continue;
            }
        }
        writer.append(token, css, outside_group);
        if (token.kind == TokenKind::Space || token.kind == TokenKind::Comment) continue;
        at_start = false;
        if (token.kind != TokenKind::Mark) continue;
        switch (css[token.start]) {
        case '(':
            ++parentheses;
            break;
        case ')':
            if (parentheses) --parentheses;
            break;
        case '[':
            ++brackets;
            break;
        case ']':
            if (brackets) --brackets;
            break;
        case '{':
            if (outside_group) {
                ++depth;
                at_start = true;
            }
            break;
        case '}':
            if (outside_group && depth) {
                --depth;
                at_start = true;
            }
            break;
        case ';':
            at_start = outside_group;
            break;
        default:
            break;
        }
    }
    return output;
}

} // namespace

std::string transform_css(std::string_view text, std::string_view public_dir, bool skip, bool rewrite,
                          bool debug) {
    auto output = rewrite_stylesheet(text, public_dir, rewrite, !debug);
    if (skip || debug) return output;
    return compact(output);
}

std::string handle_imports(std::string css, bool bubble) {
    if (css.find('@') == css.npos) return css;
    std::vector<std::array<std::size_t, 2>> imports;
    bool has_rule = false;
    std::size_t depth = 0, parentheses = 0, brackets = 0;
    for (std::size_t pos = 0; pos < css.size();) {
        const auto token = scan(css, pos);
        pos = token.end;
        if (!depth && !parentheses && !brackets && is_at(css, token, "import")) {
            const auto end = statement_end(css, pos);
            if (end < css.size() && css[end] == ';') {
                if (!bubble && has_rule) {
                    css.insert(0, import_warning);
                    return css;
                }
                if (bubble) imports.push_back({token.start, end + 1});
                pos = end + 1;
            }
        } else if (token.kind == TokenKind::Mark) {
            switch (css[token.start]) {
            case '(':
                ++parentheses;
                break;
            case ')':
                if (parentheses) --parentheses;
                break;
            case '[':
                ++brackets;
                break;
            case ']':
                if (brackets) --brackets;
                break;
            case '{':
                if (!parentheses && !brackets) {
                    ++depth;
                    has_rule = true;
                }
                break;
            case '}':
                if (!parentheses && !brackets && depth) --depth;
                break;
            default:
                break;
            }
        }
    }
    if (imports.empty()) return css;
    std::string output;
    output.reserve(css.size());
    const std::string_view original(css);
    for (const auto &range : imports)
        output.append(original.substr(range[0], range[1] - range[0]));
    std::size_t from = 0;
    for (const auto &range : imports) {
        output.append(original.substr(from, range[0] - from));
        from = range[1];
    }
    output.append(original.substr(from));
    return output;
}

} // namespace minify
