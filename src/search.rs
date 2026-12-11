//! 全文搜索：找出所有命中，支持上一个 / 下一个 / 替换 / 全部替换。不依赖界面。

use std::ops::Range;

/// 一次搜索的状态。命中范围是全文里的字节范围。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Search {
    pub pattern: String,
    pub case_sensitive: bool,
    /// 命中范围，按出现顺序排列，互不重叠
    pub hits: Vec<Range<usize>>,
    /// 当前命中在 `hits` 里的下标
    pub current: Option<usize>,
}

impl Search {
    pub fn is_empty(&self) -> bool {
        self.pattern.is_empty()
    }

    /// 重新查找。尽量保持原来的当前命中不变；原来没有命中时取 `anchor` 之后最近的一个。
    pub fn run(&mut self, text: &str, anchor: usize) {
        let old = self.current_range();
        self.hits = find_all(text, &self.pattern, self.case_sensitive);
        self.current = if self.hits.is_empty() {
            None
        } else {
            Some(match old {
                Some(r) => self.nearest(r.start),
                None => self.nearest(anchor),
            })
        };
    }

    /// 把全文 `byte` 处所在的命中设为当前命中（光标移动时同步）。`byte` 不在任何命中里时保持不变。
    pub fn select_at(&mut self, byte: usize) {
        if let Some(i) = self.hits.iter().position(|r| r.start <= byte && byte <= r.end) {
            self.current = Some(i);
        }
    }

    fn nearest(&self, byte: usize) -> usize {
        match self.hits.binary_search_by_key(&byte, |r| r.start) {
            Ok(i) => i,
            Err(i) => i.min(self.hits.len() - 1),
        }
    }

    pub fn current_range(&self) -> Option<Range<usize>> {
        self.current.and_then(|i| self.hits.get(i).cloned())
    }

    /// 跳到下一个 / 上一个命中（循环）。
    pub fn step(&mut self, forward: bool) {
        if self.hits.is_empty() {
            self.current = None;
            return;
        }
        let n = self.hits.len();
        self.current = Some(match self.current {
            None if forward => 0,
            None => n - 1,
            Some(i) => (i + if forward { 1 } else { n - 1 }) % n,
        });
    }

    /// 替换当前命中，返回新文本。
    pub fn replace_current(&self, text: &str, replacement: &str) -> Option<String> {
        let r = self.current_range()?;
        let mut out = String::with_capacity(text.len() + replacement.len());
        out.push_str(&text[..r.start]);
        out.push_str(replacement);
        out.push_str(&text[r.end..]);
        Some(out)
    }

    /// 替换全部命中，返回 (新文本, 替换的个数)。
    pub fn replace_all(&self, text: &str, replacement: &str) -> (String, usize) {
        if self.hits.is_empty() {
            return (text.to_owned(), 0);
        }
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for r in &self.hits {
            out.push_str(&text[at..r.start]);
            out.push_str(replacement);
            at = r.end;
        }
        out.push_str(&text[at..]);
        (out, self.hits.len())
    }

    /// 落在 `span` 里的命中：(范围, 是否是当前命中)。
    pub fn hits_in<'a>(&'a self, span: Range<usize>) -> impl Iterator<Item = (Range<usize>, bool)> + 'a {
        let start = span.start;
        let hits = &self.hits;
        let current = self.current;
        let mut i = hits.partition_point(|r| r.end <= start);
        std::iter::from_fn(move || loop {
            let r = hits.get(i)?;
            if r.start >= span.end {
                return None;
            }
            let is_current = current == Some(i);
            i += 1;
            return Some((r.clone(), is_current));
        })
    }
}

/// 找出 `pattern` 在 `text` 里的所有出现（互不重叠），返回字节范围。
pub fn find_all(text: &str, pattern: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    if pattern.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut at = 0;
    while at < text.len() {
        match match_length(&text[at..], pattern, case_sensitive) {
            Some(len) => {
                hits.push(at..at + len);
                at += len;
            }
            None => {
                // 前进一个字符
                at += text[at..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    hits
}

/// `haystack` 的开头是否匹配 `pattern`；匹配则返回占用 `haystack` 的字节数。
fn match_length(haystack: &str, pattern: &str, case_sensitive: bool) -> Option<usize> {
    let mut used = 0;
    let mut hay = haystack.chars();
    for p in pattern.chars() {
        let h = hay.next()?;
        let same = if case_sensitive {
            h == p
        } else {
            // 逐字符比较，忽略大小写；ASCII 之外只处理简单的一对一映射
            h.eq_ignore_ascii_case(&p) || h.to_lowercase().eq(p.to_lowercase())
        };
        if !same {
            return None;
        }
        used += h.len_utf8();
    }
    Some(used)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges<'t>(text: &'t str, pattern: &str, cs: bool) -> Vec<&'t str> {
        find_all(text, pattern, cs).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn finds_non_overlapping_hits() {
        assert_eq!(ranges("ababab", "abab", true), vec!["abab"]);
        assert_eq!(ranges("aaaa", "aa", true), vec!["aa", "aa"]);
        assert_eq!(ranges("hello", "", true), Vec::<&str>::new());
        assert_eq!(ranges("中文中文", "中文", true), vec!["中文", "中文"]);
    }

    #[test]
    fn case_insensitive_keeps_byte_offsets() {
        let text = "Rust rust RUST";
        let hits = find_all(text, "rust", false);
        assert_eq!(hits.len(), 3);
        assert_eq!(&text[hits[2].clone()], "RUST");
        assert_eq!(find_all(text, "rust", true).len(), 1);
    }

    #[test]
    fn replace_all_and_current() {
        let mut s = Search { pattern: "a".into(), case_sensitive: false, ..Default::default() };
        s.run("banana", 0);
        assert_eq!(s.hits.len(), 3);
        assert_eq!(s.current_range(), Some(1..2)); // anchor 之后最近的是第 2 个 a
        assert_eq!(s.replace_all("banana", "A").0, "bAnAnA");
        assert_eq!(s.replace_current("banana", "_").unwrap(), "b_nana");
        s.step(true);
        assert_eq!(s.current_range(), Some(3..4));
        s.step(true);
        assert_eq!(s.current_range(), Some(5..6));
        s.step(true);
        assert_eq!(s.current_range(), Some(1..2)); // 循环回第一个
        s.step(false);
        assert_eq!(s.current_range(), Some(5..6));
    }

    #[test]
    fn hits_in_span() {
        let mut s = Search { pattern: "x".into(), ..Default::default() };
        s.run("x--x--x", 0);
        let in_block: Vec<_> = s.hits_in(2..6).map(|(r, _)| r).collect();
        assert_eq!(in_block, vec![3..4]);
    }
}