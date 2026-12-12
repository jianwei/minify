#include "minify.hpp"

namespace minify {
namespace {
enum class Kind { Word, Number, String, Template, RegExp, Punctuation };
enum class Slash { RegExp, Division, Uncertain };
enum class Gap { None, Space, Line };
struct Token { std::string_view text; Kind kind = Kind::Punctuation; };
struct KeepOriginal {};

bool digit(unsigned char c) { return c >= '0' && c <= '9'; }
bool alpha(unsigned char c)
{
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')
        || c == '_' || c == '$' || c == '\\' || c >= 0x80;
}
bool word_like(const Token& t) { return t.kind == Kind::Word || t.kind == Kind::Number; }

bool needs_space(const Token& left, const Token& right)
{
    const char a = left.text.back(), b = right.text.front();
    return (word_like(left) && word_like(right))
        || (left.kind == Kind::RegExp && word_like(right))
        || (left.kind == Kind::Number && b == '.')
        || (a == b && std::string_view{"+-&|<>?*."}.find(a) != std::string_view::npos)
        || (b == '=' && std::string_view{"=+-%*/!<>&|^?"}.find(a) != std::string_view::npos)
        || (a == '/' && (b == '/' || b == '*'))
        || (a == '*' && b == '/')
        || (a == '?' && b == '.')
        || (a == '=' && b == '>')
        || (a == '<' && b == '!')
        || (a == '!' && b == '-')
        || (a == '-' && b == '>');
}

bool may_drop_line(const Token& left, const Token& right)
{
    // 保留可能影响自动分号插入的行终止符。
    return (left.kind == Kind::Punctuation
                && std::string_view{";,{([=:?"}.find(left.text) != std::string_view::npos)
        || (right.kind == Kind::Punctuation
                && std::string_view{";,})]"}.find(right.text) != std::string_view::npos);
}

bool control_word(std::string_view t)
{
    return t == "if" || t == "while" || t == "for" || t == "with" || t == "switch" || t == "catch";
}

Slash after_word(std::string_view t)
{
    if (t.size() < 2 || t.size() > 10) return Slash::Division;
    if (t == "await" || t == "yield" || t == "of" || t == "let") return Slash::Uncertain;
    if (t == "return" || t == "throw" || t == "case" || t == "else" || t == "typeof"
        || t == "void" || t == "delete" || t == "new" || t == "in" || t == "instanceof"
        || t == "do" || t == "break" || t == "continue" || t == "debugger" || t == "default") {
        return Slash::RegExp;
    }
    return Slash::Division;
}

struct Goal {
    Slash slash = Slash::RegExp;
    bool control_pending = false;
    bool member = false;
    bool label_pending = false;
    std::vector<bool> parentheses;

    void consume(const Token& token, Gap gap)
    {
        const bool after_dot = member, control = control_pending, after_jump = label_pending;
        control_pending = false;
        member = false;
        label_pending = false;
        if (token.kind == Kind::Word) {
            if (after_jump && gap != Gap::Line) {
                // break/continue 标签后的行终止符可开始新的正则语句。
                slash = Slash::RegExp;
            } else {
                slash = after_dot ? Slash::Division : after_word(token.text);
            }
            label_pending = !after_dot && (token.text == "break" || token.text == "continue");
            control_pending = !after_dot && (control_word(token.text) || (control && token.text == "await"));
            return;
        }
        if (token.kind != Kind::Punctuation) {
            slash = Slash::Division;
            return;
        }
        const auto op = token.text;
        if (op == "(") {
            parentheses.push_back(control);
        } else if (op == ")") {
            if (parentheses.empty()) throw KeepOriginal{};
            slash = parentheses.back() ? Slash::RegExp : Slash::Division;
            parentheses.pop_back();
            return;
        } else if (op == "}") {
            // 花括号可结束对象表达式，也可结束语句块。
            slash = Slash::Uncertain;
            return;
        } else if (op == "++" || op == "--") {
            if (gap == Gap::Line) slash = Slash::Uncertain;
            return;
        } else if (op == "]" || op == "." || op == "?.") {
            slash = Slash::Division;
            member = op != "]";
            return;
        }
        slash = Slash::RegExp;
    }
};

class Lexer {
public:
    explicit Lexer(std::string_view text) : text_(text) {}

    std::string minified()
    {
        std::string output;
        output.reserve(text_.size());
        Goal goal;
        goal.parentheses.reserve(16);
        Token last;
        while (pos_ < text_.size()) {
            const auto gap = trivia(last.text.empty(), &output);
            if (pos_ == text_.size()) break;
            const auto token = next(goal, 0);
            if (!last.text.empty() && gap != Gap::None && output.back() != '\n') {
                if (gap == Gap::Line && !may_drop_line(last, token)) {
                    output.push_back('\n');
                } else if (needs_space(last, token)) {
                    output.push_back(' ');
                }
            }
            output.append(token.text);
            goal.consume(token, gap);
            last = token;
        }
        return output;
    }

private:
    std::string_view text_;
    std::size_t pos_ = 0;

    unsigned char byte(std::size_t ahead = 0) const
    {
        return pos_ + ahead < text_.size() ? static_cast<unsigned char>(text_[pos_ + ahead]) : 0;
    }
    bool at(std::string_view value) const { return text_.substr(pos_).starts_with(value); }
    bool unicode_line() const
    {
        return byte() == 0xe2 && byte(1) == 0x80 && (byte(2) == 0xa8 || byte(2) == 0xa9);
    }
    bool line() const { return byte() == '\n' || byte() == '\r' || unicode_line(); }
    std::size_t unicode_space() const
    {
        if (byte() == 0xc2 && byte(1) == 0xa0) return 2;
        if ((byte() == 0xe1 && byte(1) == 0x9a && byte(2) == 0x80)
            || (byte() == 0xe2 && byte(1) == 0x80
                && ((byte(2) >= 0x80 && byte(2) <= 0x8a) || byte(2) == 0xaf))
            || (byte() == 0xe2 && byte(1) == 0x81 && byte(2) == 0x9f)
            || (byte() == 0xe3 && byte(1) == 0x80 && byte(2) == 0x80)
            || (byte() == 0xef && byte(1) == 0xbb && byte(2) == 0xbf)) return 3;
        return 0;
    }
    static bool any_line(std::string_view value)
    {
        return value.find_first_of("\r\n") != std::string_view::npos
            || value.find("\xe2\x80\xa8") != std::string_view::npos
            || value.find("\xe2\x80\xa9") != std::string_view::npos;
    }
    static void keep_comment(std::string* out, std::string_view value, bool previous_line, bool single)
    {
        if (!out) return;
        if (!out->empty() && out->back() != '\n') {
            if (previous_line) out->push_back('\n');
            else if (out->back() == '/') out->push_back(' ');
        }
        out->append(value);
        if (single) out->push_back('\n');
    }
    Gap trivia(bool start_of_script, std::string* out = nullptr)
    {
        Gap gap = Gap::None;
        while (pos_ < text_.size()) {
            const auto c = byte();
            if (c == '\n' || c == '\r' || (c == 0xe2 && unicode_line())) {
                pos_ += c < 0x80 ? 1 : 3;
                gap = Gap::Line;
                continue;
            }
            if (c == ' ' || c == '\t' || c == '\v' || c == '\f') {
                ++pos_;
            } else if (c >= 0x80) {
                const auto space = unicode_space();
                if (!space) break;
                pos_ += space;
            } else if ((c == '<' && at("<!--")) || (c == '-' && (start_of_script || gap == Gap::Line) && at("-->"))) {
                throw KeepOriginal{};
            } else if (c == '/' && byte(1) == '*') {
                const auto end = text_.find("*/", pos_ + 2);
                if (end == std::string_view::npos) throw Unsupported("JavaScript 块注释缺少结束符");
                const auto comment = text_.substr(pos_, end + 2 - pos_);
                if (byte(2) == '!' || byte(2) == '@') keep_comment(out, comment, gap == Gap::Line, false);
                pos_ = end + 2;
                if (any_line(comment)) gap = Gap::Line;
            } else if ((c == '/' && byte(1) == '/') || (pos_ == 0 && c == '#' && byte(1) == '!')) {
                const auto start = pos_;
                const bool keep = c == '#' || byte(2) == '@';
                while (pos_ < text_.size() && !line()) ++pos_;
                if (keep) keep_comment(out, text_.substr(start, pos_ - start), gap == Gap::Line, true);
                gap = Gap::Line;
            } else {
                break;
            }
            if (gap == Gap::None) gap = Gap::Space;
        }
        return gap;
    }
    void escape()
    {
        if (++pos_ == text_.size()) throw Unsupported("JavaScript 转义被截断");
        if (byte() == '\r' && byte(1) == '\n') ++pos_;
        ++pos_;
    }
    void quoted(unsigned char quote)
    {
        ++pos_;
        while (pos_ < text_.size() && byte() != '\r' && byte() != '\n') {
            if (byte() == quote) {
                ++pos_;
                return;
            }
            if (byte() == '\\') escape();
            else ++pos_;
        }
        throw Unsupported("JavaScript 字符串缺少结束引号");
    }
    void name()
    {
        while (alpha(byte()) || digit(byte())) {
            const auto c = byte();
            if (c >= 0x80 && (unicode_line() || unicode_space())) break;
            if (c == '\\' && at("\\u{")) {
                const auto end = text_.find('}', pos_ + 3);
                if (end == std::string_view::npos) throw Unsupported("JavaScript 标识符转义缺少结束符");
                pos_ = end + 1;
            } else {
                ++pos_;
            }
        }
    }
    void digits()
    {
        while (digit(byte()) || byte() == '_') ++pos_;
    }
    void number()
    {
        if (byte() == '0' && std::string_view{"xXbBoO"}.find(byte(1)) != std::string_view::npos) {
            pos_ += 2;
            name();
            return;
        }
        digits();
        if (byte() == '.') {
            ++pos_;
            digits();
        }
        if (byte() == 'e' || byte() == 'E') {
            ++pos_;
            if (byte() == '+' || byte() == '-') ++pos_;
            digits();
        }
        if (byte() == 'n') ++pos_;
    }
    void regexp()
    {
        ++pos_;
        bool character_set = false;
        while (pos_ < text_.size() && !line()) {
            const auto c = byte();
            if (c == '\\') {
                if (byte(1) == '\r' || byte(1) == '\n') break;
                escape();
                continue;
            }
            ++pos_;
            if (c == '[') character_set = true;
            else if (c == ']') character_set = false;
            else if (c == '/' && !character_set) {
                name();
                return;
            }
        }
        throw Unsupported("JavaScript 正则表达式缺少结束符");
    }
    void interpolation(unsigned depth)
    {
        Goal goal;
        std::size_t braces = 0;
        while (pos_ < text_.size()) {
            const auto gap = trivia(false);
            if (pos_ == text_.size()) break;
            const auto token = next(goal, depth);
            if (token.text == "}" && braces == 0) return;
            if (token.text == "{") ++braces;
            else if (token.text == "}") --braces;
            goal.consume(token, gap);
        }
        throw Unsupported("JavaScript 模板插值缺少结束符");
    }
    void template_literal(unsigned depth)
    {
        if (depth >= 64) throw KeepOriginal{};
        ++pos_;
        while (pos_ < text_.size()) {
            if (byte() == '`') {
                ++pos_;
                return;
            }
            if (byte() == '\\') {
                escape();
            } else if (byte() == '$' && byte(1) == '{') {
                pos_ += 2;
                interpolation(depth + 1);
            } else {
                ++pos_;
            }
        }
        throw Unsupported("JavaScript 模板字符串缺少结束符");
    }
    void punctuation()
    {
        const auto first = byte(), second = byte(1);
        std::size_t length = 1;
        switch (first) {
            case '=':
            case '!':
                if (second == '=') length = byte(2) == '=' ? 3 : 2;
                else if (first == '=' && second == '>') length = 2;
                break;
            case '<':
            case '>':
                if (second == first) {
                    length = first == '>' && byte(2) == '>' ? 3 : 2;
                    if (byte(length) == '=') ++length;
                } else if (second == '=') {
                    length = 2;
                }
                break;
            case '?':
            case '*':
            case '&':
            case '|':
                if (second == first) length = byte(2) == '=' ? 3 : 2;
                else if (first != '?' && second == '=') length = 2;
                else if (first == '?' && second == '.' && !digit(byte(2))) length = 2;
                break;
            case '+':
            case '-':
                if (second == first || second == '=') length = 2;
                break;
            case '/':
            case '%':
            case '^':
                if (second == '=') length = 2;
                break;
            case '.':
                if (second == '.' && byte(2) == '.') length = 3;
                break;
            default:
                break;
        }
        pos_ += length;
    }
    Token next(const Goal& goal, unsigned depth)
    {
        const auto start = pos_;
        const auto c = byte();
        Kind kind;
        if (alpha(c) || (c == '#' && alpha(byte(1)))) {
            if (c == '#') ++pos_;
            name();
            kind = Kind::Word;
        } else if (digit(c) || (c == '.' && digit(byte(1)))) {
            number();
            kind = Kind::Number;
        } else if (c == '\'' || c == '"') {
            quoted(c);
            kind = Kind::String;
        } else if (c == '`') {
            template_literal(depth);
            kind = Kind::Template;
        } else if (c == '/' && goal.slash != Slash::Division) {
            if (goal.slash == Slash::Uncertain) throw KeepOriginal{};
            regexp();
            kind = Kind::RegExp;
        } else {
            punctuation();
            kind = Kind::Punctuation;
        }
        return {text_.substr(start, pos_ - start), kind};
    }
};
} // namespace

std::string minify_js(std::string_view text)
{
    try {
        return Lexer{text}.minified();
    } catch (const KeepOriginal&) {
        return std::string(text);
    }
}
} // namespace minify
