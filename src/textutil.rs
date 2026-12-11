//! 文本工具：字节/字符索引换算、行处理、显示宽度、字数统计、行尾归一化。

use std::ops::Range;

/// 一行在文本中的范围（不含换行符）。文档内部统一使用 `\n` 换行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineSpan {
    /// 行首（字节偏移）
    pub start: usize,
    /// 行尾（不含换行符）
    pub end: usize,
}

impl LineSpan {
    pub fn range(&self) -> Range<usize> {
        self.start..self.end
    }
}

/// 把文本切成行。空文本返回一个空行；以 `\n` 结尾的文本末尾算一个空行。
pub fn line_spans(text: &str) -> Vec<LineSpan> {
    let mut spans = Vec::with_capacity(text.len() / 40 + 4);
    let mut start = 0;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            spans.push(LineSpan { start, end: i });
            start = i + 1;
        }
    }
    spans.push(LineSpan { start, end: text.len() });
    spans
}

/// 把字节偏移收缩到最近的字符边界。
pub fn clamp_boundary(s: &str, mut byte: usize) -> usize {
    if byte > s.len() {
        byte = s.len();
    }
    while byte > 0 && !s.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// 字符索引 -> 字节偏移（越界时取文本末尾）。
pub fn char_to_byte(s: &str, char_idx: usize) -> usize {
    if let Some((b, _)) = s.char_indices().nth(char_idx) {
        b
    } else {
        s.len()
    }
}

/// 字节偏移 -> 字符索引（越界时取末尾）。
pub fn byte_to_char(s: &str, byte: usize) -> usize {
    let byte = clamp_boundary(s, byte);
    s[..byte].chars().count()
}

/// 行首空格数（Tab 记为 1）。
pub fn leading_spaces(line: &str) -> usize {
    line.chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .count()
}

/// 去掉 UTF-8 BOM。
pub fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

/// 行尾归一化为 `\n`，返回 (新文本, 原文是否含 CR)。
pub fn normalize_newlines(s: &str) -> (String, bool) {
    if s.contains('\r') {
        (s.replace("\r\n", "\n").replace('\r', "\n"), true)
    } else {
        (s.to_string(), false)
    }
}

fn is_wide(c: char) -> bool {
    let u = c as u32;
    (0x1100..=0x115F).contains(&u)
        || ((0x2E80..=0xA4CF).contains(&u) && u != 0x303F)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE6F).contains(&u)
        || (0xFF00..=0xFF60).contains(&u)
        || (0xFFE0..=0xFFE6).contains(&u)
        || (0x20000..=0x3FFFD).contains(&u)
}

/// 终端意义上的显示宽度（全角/CJK 字符算 2）。
pub fn display_width(s: &str) -> usize {
    s.chars()
        .filter(|c| !c.is_control())
        .map(|c| if is_wide(c) { 2 } else { 1 })
        .sum()
}

/// 是否中日韩文字（按"字"计数）。
pub fn is_cjk(c: char) -> bool {
    let u = c as u32;
    (0x4E00..=0x9FFF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x3040..=0x30FF).contains(&u)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0x20000..=0x2FA1F).contains(&u)
}

/// 字数统计：CJK 按字计，其余按"字母数字连续串"计词。
pub fn count_words(text: &str) -> usize {
    let mut words = 0usize;
    let mut in_word = false;
    for c in text.chars() {
        if is_cjk(c) {
            words += 1;
            in_word = false;
        } else if c.is_alphanumeric() || c == '_' {
            if !in_word {
                words += 1;
                in_word = true;
            }
        } else {
            in_word = false;
        }
    }
    words
}

/// 字符数（不含空白）。
pub fn count_chars(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

/// 文档统计信息。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub words: usize,
    pub chars: usize,
    pub lines: usize,
}

impl Stats {
    pub fn of(text: &str) -> Self {
        let mut lines = text.split('\n').count();
        if text.is_empty() {
            lines = 0;
        }
        Self { words: count_words(text), chars: count_chars(text), lines }
    }

    /// 估计阅读分钟数。
    pub fn reading_minutes(&self) -> usize {
        (self.words + 299) / 300
    }
}

/// 全文字节偏移 -> (行号从 1 开始, 列显示宽度从 1 开始)。
pub fn line_col(text: &str, byte: usize) -> (usize, usize) {
    let byte = clamp_boundary(text, byte);
    let mut line = 1usize;
    let mut line_start = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if i >= byte {
            break;
        }
        if b == b'\n' {
            line += 1;
            line_start = i + 1;
        }
    }
    (line, display_width(&text[line_start..byte]) + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_basic() {
        let l = line_spans("ab\ncd");
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].range(), 0..2);
        assert_eq!(l[1].range(), 3..5);
        let l = line_spans("ab\n");
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].range(), 3..3);
        assert_eq!(line_spans("").len(), 1);
    }

    #[test]
    fn index_conv() {
        let s = "中文abc";
        assert_eq!(char_to_byte(s, 2), 6);
        assert_eq!(byte_to_char(s, 6), 2);
        assert_eq!(byte_to_char(s, 4), 1); // 4 不是字符边界，收缩到 3
        assert_eq!(char_to_byte(s, 99), s.len());
    }

    #[test]
    fn words() {
        assert_eq!(count_words("hello world"), 2);
        assert_eq!(count_words("你好，世界!"), 4);
        assert_eq!(count_words("Rust 是 system 编程语言"), 7); // 中文按字计
    }

    #[test]
    fn line_col_cjk() {
        let (l, c) = line_col("ab\n你好x", 3 + 6);
        assert_eq!((l, c), (2, 5));
    }
}
