//! 代码块的简单语法着色：注释、字符串、数字、关键字。不求覆盖所有语言，够看清结构就行。

use egui::text::LayoutJob;
use egui::{FontId, TextFormat};

use crate::theme::EditorPalette;

/// 记号类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Plain,
    Comment,
    String,
    Number,
    Keyword,
}

/// 行注释的起始符号；空串表示这种语言没有行注释。
fn line_comment(lang: &str) -> &'static str {
    match lang {
        "python" | "py" | "bash" | "sh" | "zsh" | "shell" | "ruby" | "rb" | "yaml" | "yml" | "toml" | "perl"
        | "r" | "makefile" | "dockerfile" | "cmake" | "powershell" | "ps1" | "elixir" | "coffee" => "#",
        "sql" | "lua" | "haskell" | "hs" | "ada" | "vhdl" => "--",
        "html" | "htm" | "xml" | "svg" | "css" | "scss" | "less" => "",
        _ => "//",
    }
}

/// 常见语言的关键字并集。认不出的语言也用它，多标了不影响阅读。
const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "case", "catch", "chan", "class", "const", "continue", "crate", "def",
    "default", "delete", "do", "dyn", "else", "enum", "export", "extends", "extern", "false", "final",
    "finally", "fn", "for", "from", "func", "function", "go", "if", "impl", "implements", "import", "in",
    "inline", "insert", "interface", "into", "let", "match", "mod", "mut", "namespace", "new", "nil",
    "None", "not", "null", "override", "package", "pass", "priv", "private", "protected", "pub", "public",
    "raise", "range", "ref", "return", "select", "self", "Self", "static", "struct", "super", "switch",
    "trait", "true", "True", "try", "type", "typedef", "typename", "union", "unsafe", "update", "use",
    "val", "var", "virtual", "where", "while", "with", "yield",
];

/// 把代码切成带类别的记号，依次交给 `emit`。拼起来就是原文。
pub fn tokenize<'t>(text: &'t str, lang: &str, mut emit: impl FnMut(&'t str, Kind)) {
    let comment = line_comment(lang);
    let markup = comment.is_empty();
    let mut at = 0;
    // 上一个记号是不是标识符 / 数字（避免把 `x2` 里的 2 当成数字）
    let mut after_word = false;
    while at < text.len() {
        let rest = &text[at..];
        let first = rest.chars().next().unwrap_or('\0');
        let (token, kind, word) = if !comment.is_empty() && rest.starts_with(comment) {
            (&rest[..rest.find('\n').unwrap_or(rest.len())], Kind::Comment, false)
        } else if rest.starts_with("/*") {
            (&rest[..rest[2..].find("*/").map_or(rest.len(), |k| k + 4)], Kind::Comment, false)
        } else if markup && rest.starts_with("<!--") {
            (&rest[..rest[4..].find("-->").map_or(rest.len(), |k| k + 7)], Kind::Comment, false)
        } else if matches!(first, '"' | '\'' | '`') {
            let len = string_len(rest, first).min(rest.len());
            (&rest[..len], Kind::String, false)
        } else if first.is_whitespace() {
            // 连同换行在内的空白一起输出；行注释在下一个记号处判断
            (&rest[..rest.find(|c: char| !c.is_whitespace()).unwrap_or(rest.len())], Kind::Plain, false)
        } else if first.is_ascii_digit() && !after_word {
            (number_token(rest), Kind::Number, true)
        } else if first.is_alphabetic() || first == '_' {
            let token = &rest[..rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len())];
            let keyword = token.is_ascii() && KEYWORDS.binary_search(&token).is_ok();
            (token, if keyword { Kind::Keyword } else { Kind::Plain }, true)
        } else {
            // 其它符号：连成一串输出，遇到注释、字符串、空白或单词为止
            let mut end = 0;
            for (k, c) in rest.char_indices() {
                let stops = c.is_whitespace()
                    || c.is_alphanumeric()
                    || c == '_'
                    || (comment.starts_with(c) && rest[k..].starts_with(comment))
                    || rest[k..].starts_with("/*")
                    || (markup && rest[k..].starts_with("<!--"));
                if stops {
                    end = k;
                    break;
                }
            }
            let end = if end == 0 { first.len_utf8() } else { end };
            (&rest[..end], Kind::Plain, false)
        };
        emit(token, kind);
        at += token.len();
        after_word = word;
    }
}

/// 从 `rest[0]`（数字）开始的数字记号。
///
/// 接受这几种写法：下划线分隔（`1_000`）、小数（`1.5`、`.5` 不算，因为开头不是数字）、
/// 十六进制（`0x1F`）、指数（`1e5`、`1.5e-3`）。
/// 所以 `2px`、`10em` 里的单位不算数字，而 `123.toString()` 里结尾的点也不算。
fn number_token(rest: &str) -> &str {
    let b = rest.as_bytes();
    let digits = |c: u8| c.is_ascii_digit() || c == b'_';
    if b[0] == b'0' && b.get(1).is_some_and(|c| *c == b'x' || *c == b'X') {
        let end = take_while(b, 2, |c| c.is_ascii_hexdigit() || c == b'_');
        return &rest[..end];
    }
    let mut i = take_while(b, 0, digits);
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
        i = take_while(b, i + 1, digits);
    }
    if b.get(i).is_some_and(|c| matches!(c, b'e' | b'E')) {
        let sign = usize::from(b.get(i + 1).is_some_and(|c| *c == b'+' || *c == b'-'));
        if b.get(i + 1 + sign).is_some_and(|c| c.is_ascii_digit()) {
            i = take_while(b, i + 1 + sign, digits);
        }
    }
    &rest[..i]
}

/// 从 `start` 起满足 `pred` 的字节数（到末尾为止）。
fn take_while(b: &[u8], start: usize, pred: impl Fn(u8) -> bool) -> usize {
    (start..b.len()).take_while(|&i| pred(b[i])).count() + start
}

/// 从 `rest[0]`（引号）开始的字符串长度。
fn string_len(rest: &str, quote: char) -> usize {
    let bytes = rest.as_bytes();
    let triple = quote != '\'' && bytes.get(1) == Some(&(quote as u8)) && bytes.get(2) == Some(&(quote as u8));
    if triple {
        // 注意要按“三个引号连在一起”找；写成 &[quote; 3] 会变成“其中任意一个”
        let close: String = std::iter::repeat(quote).take(3).collect();
        return rest[3..].find(close.as_str()).map_or(rest.len(), |k| k + 6);
    }
    let mut escaped = false;
    for (k, c) in rest.char_indices().skip(1) {
        if c == '\n' {
            return k; // 没闭合的字符串在行尾结束
        }
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == quote {
            return k + c.len_utf8();
        }
    }
    rest.len()
}

/// 整段代码的 [`LayoutJob`]：文本和源码逐字相同（可以直接交给 `TextEdit` 的 `layouter`）。
/// `wrap_width` 是换行宽度；`f32::INFINITY` 表示不换行。
pub fn code_job(text: &str, lang: &str, font: FontId, line_height: f32, palette: &EditorPalette, wrap_width: f32) -> LayoutJob {
    let base = TextFormat::simple(font, palette.block_text);
    let with = |color| TextFormat { color, ..base.clone() };
    let formats = [
        base.clone(),
        with(palette.src_comment),
        with(palette.src_string),
        with(palette.src_number),
        with(palette.src_keyword),
    ];
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    job.break_on_newline = true;
    tokenize(text, lang, |token, kind| {
        let mut format = formats[kind as usize].clone();
        format.line_height = Some(line_height);
        job.append(token, 0.0, format);
    });
    if job.sections.is_empty() {
        let mut format = base;
        format.line_height = Some(line_height);
        job.append("", 0.0, format);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::{Keyword, Number, Plain};

    /// 只保留非空白记号，方便比较。
    fn words<'t>(text: &'t str, lang: &str) -> Vec<(&'t str, Kind)> {
        tokens(text, lang).into_iter().filter(|(t, _)| !t.chars().all(char::is_whitespace)).collect()
    }

    fn tokens<'t>(text: &'t str, lang: &str) -> Vec<(&'t str, Kind)> {
        let mut out = Vec::new();
        tokenize(text, lang, |t, k| out.push((t, k)));
        out
    }

    #[test]
    fn tokens_join_back_to_source() {
        for (text, lang) in [
            ("fn main() { let s = \"a//b\"; } // note\n\tx += 0x1F;", "rust"),
            ("# comment\ndef f(a='\\n'):\n    return \"\"\"multi\nline\"\"\"", "python"),
            ("中文 注释 # 后面\nSELECT * FROM t -- x", "sql"),
            ("<!-- c --> <div class='a'>中文</div>", "html"),
            ("", "js"),
            ("1.5 100 1_000 123.toString() 2px", "css"),
            ("\"未闭合", "js"),
            ("/* 块 */ x /* 没闭合", "c"),
        ] {
            let joined: String = tokens(text, lang).into_iter().map(|(t, _)| t).collect();
            assert_eq!(joined, text, "{text:?}");
        }
    }

    #[test]
    fn kinds() {
        // let ␣ x ␣ = ␣ "s" ; ␣ // c     （空白也是记号）
        assert_eq!(
            tokens("let x = \"s\"; // c", "rust"),
            vec![
                ("let", Kind::Keyword),
                (" ", Kind::Plain),
                ("x", Kind::Plain),
                (" ", Kind::Plain),
                ("=", Kind::Plain),
                (" ", Kind::Plain),
                ("\"s\"", Kind::String),
                (";", Kind::Plain),
                (" ", Kind::Plain),
                ("// c", Kind::Comment),
            ]
        );
        assert_eq!(words("a = 12.5", "js"), vec![("a", Plain), ("=", Plain), ("12.5", Number)]);
        assert_eq!(words("x2 2px", "css"), vec![("x2", Plain), ("2", Number), ("px", Plain)]);
        assert_eq!(words("a = 12.5 0x1F 1e5 1.5e-3 10em", "js"), vec![
            ("a", Plain), ("=", Plain), ("12.5", Number), ("0x1F", Number), ("1e5", Number), ("1.5e-3", Number), ("10", Number), ("em", Plain),
        ]);
        assert_eq!(words("123.toString()", "js"), vec![("123", Number), (".", Plain), ("toString", Plain), ("(", Plain), (")", Plain)]);
        assert_eq!(words("struct fn_ fn", "rust"), vec![("struct", Keyword), ("fn_", Plain), ("fn", Keyword)]);
    }

    #[test]
    fn triple_quoted_strings_never_overrun() {
        // 曾经在这里越界：找收尾的三个引号时只按“其中一个引号”匹配，长度算多了
        for text in ["\"\"\"a\"", "\"\"\"\"", "'''x'", "```js`", "\"\"\"ok\"\"\"", "\"\"\"\"\"\"", "'''a''b'"] {
            for lang in ["python", "rust", "html", ""] {
                let joined: String = tokens(text, lang).into_iter().map(|(t, _)| t).collect();
                assert_eq!(joined, text, "{text:?} lang={lang}");
            }
        }
    }

    #[test]
    fn every_prefix_of_the_sample_document_tokenizes() {
        // 用户逐字输入时，每一个中间状态都会被送去着色，一个都不能崩
        let sample = include_str!("sample.md");
        for lang in ["rust", "python", "html", ""] {
            let mut ends: Vec<usize> = sample.char_indices().map(|(i, _)| i).collect();
            ends.push(sample.len());
            for end in ends {
                let part = &sample[..end];
                let joined: String = tokens(part, lang).into_iter().map(|(t, _)| t).collect();
                assert_eq!(joined, part, "lang={lang} end={end}");
            }
        }
    }
}