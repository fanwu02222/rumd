//! 文本工具：字节/字符索引换算、行处理、行尾归一化。
//!
//! 字数统计不在这里：状态栏用 `app::counts`，口径由它自己的测试锁定。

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

}
