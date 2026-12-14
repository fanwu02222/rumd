//! 管道表格（GFM）：把表格源码拆成单元格，供只读态画成网格。不依赖界面。

/// 单元格对齐方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// 一张拆好的表。`rows[0]` 是表头。
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub aligns: Vec<Align>,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    pub fn cols(&self) -> usize {
        self.aligns.len()
    }

    /// 行数（含表头）。和 [`Self::cols`] 对称；表格编辑功能接入后会在界面里用到。
    #[allow(dead_code)]
    pub fn rows(&self) -> usize {
        self.rows.len()
    }
}

/// 把一行拆成单元格：`\|` 是转义的竖线，不分开单元格；行首行尾的 `|` 不产生空单元格。
pub fn split_row(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cur.push('|');
                chars.next();
            }
            '|' => {
                cells.push(cur.trim().to_owned());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    cells.push(cur.trim().to_owned());

    let t = line.trim();
    if t.starts_with('|') && cells.first().is_some_and(String::is_empty) {
        cells.remove(0);
    }
    if t.ends_with('|') && !t.ends_with("\\|") && cells.last().is_some_and(String::is_empty) {
        cells.pop();
    }
    cells
}

/// 分隔行（`| --- | :-: | --: |`）-> 每列的对齐方式；不是分隔行返回 None。
/// 每个单元格至少一个短横线（和 pulldown-cmark、块切分的判定一致），冒号决定对齐。
pub fn parse_delimiter(line: &str) -> Option<Vec<Align>> {
    let cells = split_row(line);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for c in &cells {
        let left = c.starts_with(':');
        let right = c.ends_with(':');
        let dashes = &c[usize::from(left)..c.len() - usize::from(right)];
        if dashes.is_empty() || !dashes.chars().all(|d| d == '-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => Align::Center,
            (true, false) => Align::Left,
            (false, true) => Align::Right,
            (false, false) => Align::Left,
        });
    }
    Some(aligns)
}

fn pad(mut row: Vec<String>, cols: usize) -> Vec<String> {
    row.truncate(cols);
    while row.len() < cols {
        row.push(String::new());
    }
    row
}

/// 解析表格源码：第二行必须是分隔行，列数以它为准，其余行不足的补空、超出的丢弃。
pub fn parse(text: &str) -> Option<Table> {
    let mut lines = text.lines();
    let head = lines.next()?;
    let aligns = parse_delimiter(lines.next()?)?;
    let cols = aligns.len();
    let mut rows = vec![pad(split_row(head), cols)];
    for line in lines {
        let row = split_row(line);
        rows.push(pad(row, cols));
    }
    Some(Table { aligns, rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_cells_and_keeps_escaped_pipes() {
        assert_eq!(split_row("| a | b |"), vec!["a", "b"]);
        assert_eq!(split_row("a | b"), vec!["a", "b"]);
        assert_eq!(split_row("| a\\|b |"), vec!["a|b"]);
        // 行尾是转义的竖线：不能当成结束符丢掉最后一个单元格
        assert_eq!(split_row("| a | b\\|"), vec!["a", "b|"]);
    }

    #[test]
    fn parses_alignments() {
        let t = parse("| 左 | 中 | 右 |\n| --- | :-: | --: |\n| 1 | 2 | 3 |\n| 4 |").unwrap();
        assert_eq!(t.cols(), 3);
        assert_eq!(t.rows(), 3);
        assert_eq!(t.aligns, vec![Align::Left, Align::Center, Align::Right]);
        assert_eq!(t.rows[2], vec!["4", "", ""]);
        assert_eq!(t.rows[0], vec!["左", "中", "右"]);
    }

    #[test]
    fn rejects_non_tables() {
        assert!(parse("只有一行").is_none());
        // 一个短横线就够了（和 pulldown-cmark 一致）
        assert!(parse("| a |\n| - |\n| b |").is_some());
        // 单元格里没有短横线、有别的字符、或者竖线背靠背：都不是分隔行
        assert!(parse("| a |\n|   |\n| b |").is_none());
        assert!(parse("| a |\n| = |\n| b |").is_none());
        assert!(parse("| a |\n| - || - |\n| b |").is_none());
        assert!(parse("| a |\n| x --- |\n| b |").is_none());
    }
}