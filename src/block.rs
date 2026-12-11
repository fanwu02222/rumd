//! 块级结构：把全文切成可独立编辑/渲染的块（Typora 的"段落级"模型）。
//!
//! 每个块记录自己在全文中的字节范围 `span`，以及"可编辑内容"范围 `content`
//! （去掉了 `# `、`- ` 等结构前缀之后的部分）。全文是唯一的真相源，
//! 块列表只是它的派生视图，文本变化后重新切分。

use std::borrow::Cow;
use std::ops::Range;

use crate::textutil::{self, LineSpan};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fence {
    pub ch: char,
    pub len: usize,
    pub indent: usize,
}

/// 一次"替换 [at, at+old_len) 为 new_len 字节"的编辑，用于让未受影响的块保持 id 稳定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditSpan {
    pub at: usize,
    pub old_len: usize,
    pub new_len: usize,
}

/// 列表项标记。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListMarker {
    Bullet(char),
    Number { start: u64, delim: char },
}

impl ListMarker {
    pub fn text(self) -> String {
        match self {
            ListMarker::Bullet(c) => c.to_string(),
            ListMarker::Number { start, delim } => format!("{start}{delim}"),
        }
    }

    /// 回车新建下一个列表项时使用的标记（有序递增）。
    pub fn next(self) -> ListMarker {
        match self {
            ListMarker::Number { start, delim } => ListMarker::Number { start: start + 1, delim },
            other => other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockKind {
    /// 空行（可点击获得焦点的空段落）
    Blank,
    /// 普通段落（可含软换行）
    Paragraph,
    /// ATX / Setext 标题（1..=6）
    Heading { level: u8 },
    /// 引用块：每行以 `>` 开头
    Quote,
    /// 列表项（含续行）。`task` 为 Some 表示任务列表项，值为是否勾选。
    ListItem { indent: usize, marker: ListMarker, task: Option<bool> },
    /// 代码块；`fence` 为 None 表示缩进代码块
    CodeBlock { lang: String, fence: Option<Fence>, closed: bool },
    /// `$$` 数学块
    MathBlock { inline: bool, closed: bool },
    /// 表格（整体作为源码编辑）
    Table,
    /// 分隔线
    ThematicBreak,
    /// HTML 块
    HtmlBlock,
    /// YAML / TOML front matter
    FrontMatter,
}

impl BlockKind {
    /// 由可编辑文本还原成应写回全文、替换块范围的 Markdown 源码。
    pub fn render_content(&self, new_content: &str) -> String {
        match self {
            BlockKind::Blank | BlockKind::Paragraph | BlockKind::Table | BlockKind::HtmlBlock => {
                new_content.to_string()
            }
            BlockKind::Heading { level } => {
                let one_line = new_content.replace(['\n', '\r'], " ");
                format!("{} {}", "#".repeat(*level as usize), one_line)
            }
            BlockKind::Quote => new_content
                .split('\n')
                .map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") })
                .collect::<Vec<_>>()
                .join("\n"),
            BlockKind::ListItem { indent, marker, task } => {
                let head = format!(
                    "{}{} {}",
                    " ".repeat(*indent),
                    marker.text(),
                    match task {
                        Some(true) => "[x] ",
                        Some(false) => "[ ] ",
                        None => "",
                    }
                );
                format!("{head}{new_content}")
            }
            BlockKind::CodeBlock { lang, fence: Some(f), .. } => {
                let open = format!("{}{}{}", " ".repeat(f.indent), f.ch.to_string().repeat(f.len), lang);
                let close = f.ch.to_string().repeat(f.len);
                match new_content {
                    "" => format!("{open}\n{close}"),
                    s if s.ends_with('\n') => format!("{open}\n{s}{close}"),
                    s => format!("{open}\n{s}\n{close}"),
                }
            }
            BlockKind::CodeBlock { fence: None, .. } => new_content.to_string(),
            BlockKind::MathBlock { inline, .. } => {
                if *inline {
                    format!("$${new_content}$$")
                } else if new_content.ends_with('\n') || new_content.is_empty() {
                    format!("$$\n{new_content}$$")
                } else {
                    format!("$$\n{new_content}\n$$")
                }
            }
            BlockKind::FrontMatter => match new_content {
                "" => "---\n---".to_string(),
                s if s.ends_with('\n') => format!("---\n{s}---"),
                s => format!("---\n{s}\n---"),
            },
            BlockKind::ThematicBreak => String::new(),
        }
    }

    /// 块前缀（结构标记）在全文中占的字节数，用于换算光标位置。
    pub fn prefix_len(&self) -> usize {
        match self {
            BlockKind::Heading { level } => *level as usize + 1,
            BlockKind::Quote => 2,
            BlockKind::ListItem { indent, marker, task } => {
                indent + marker.text().len() + 1 + if task.is_some() { 4 } else { 0 }
            }
            _ => 0,
        }
    }

    pub fn is_list_item(&self) -> bool {
        matches!(self, BlockKind::ListItem { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub id: BlockId,
    pub kind: BlockKind,
    /// 在全文中的字节范围（不含块末尾换行）
    pub span: Range<usize>,
    /// 可编辑内容的字节范围（Quote 等多前缀块只作定位参考）
    pub content: Range<usize>,
}

impl Block {
    pub fn is_blank(&self) -> bool {
        self.kind == BlockKind::Blank
    }

    pub fn is_editable(&self) -> bool {
        !matches!(self.kind, BlockKind::ThematicBreak)
    }

    pub fn heading_level(&self) -> Option<u8> {
        match self.kind {
            BlockKind::Heading { level } => Some(level),
            _ => None,
        }
    }

    /// 是否是"逻辑单行"的块（回车表示结束该块而不是换行）。
    pub fn is_single_line(&self) -> bool {
        matches!(self.kind, BlockKind::Heading { .. })
    }

    /// 编辑态是否使用代码（等宽）样式。
    pub fn is_code_like(&self) -> bool {
        matches!(
            self.kind,
            BlockKind::CodeBlock { .. }
                | BlockKind::MathBlock { .. }
                | BlockKind::FrontMatter
                | BlockKind::Table
                | BlockKind::HtmlBlock
        )
    }

    /// 取出可编辑文本。
    pub fn extract<'a>(&self, text: &'a str) -> Cow<'a, str> {
        match &self.kind {
            BlockKind::Blank | BlockKind::ThematicBreak => Cow::Borrowed(""),
            BlockKind::Quote => Cow::Owned(strip_quote_prefixes(slice_clamped(text, &self.span))),
            BlockKind::ListItem { task: Some(_), .. } => {
                let c = slice_clamped(text, &self.content);
                Cow::Borrowed(&c[task_prefix_len(c)..])
            }
            _ => Cow::Borrowed(slice_clamped(text, &self.content)),
        }
    }

    pub fn render(&self, new_content: &str) -> String {
        self.kind.render_content(new_content)
    }

    /// 可编辑文本 "你好\n世界\n"：下标 2 是换行，"世" 是下标 3
    pub fn byte_pos(&self, text: &str, extracted: &str, char_idx: usize) -> usize {
        let byte = textutil::char_to_byte(extracted, char_idx);
        match &self.kind {
            BlockKind::Quote => {
                self.span.start + quote_byte_pos(slice_clamped(text, &self.span), extracted, byte)
            }
            BlockKind::ListItem { task: Some(_), .. } => {
                let c = slice_clamped(text, &self.content);
                self.content.start + task_prefix_len(c) + byte
            }
            _ => self.content.start + byte,
        }
    }

    /// 全文字节位置 -> 可编辑文本里的字符索引。
    pub fn char_idx_at(&self, text: &str, byte_pos: usize) -> usize {
        let extracted = self.extract(text);
        let base = match &self.kind {
            BlockKind::Quote => {
                return quote_char_idx(
                    slice_clamped(text, &self.span),
                    &extracted,
                    byte_pos.saturating_sub(self.span.start),
                )
            }
            BlockKind::ListItem { task: Some(_), .. } => {
                self.content.start + task_prefix_len(slice_clamped(text, &self.content))
            }
            _ => self.content.start,
        };
        if byte_pos <= base {
            0
        } else if byte_pos >= base + extracted.len() {
            extracted.chars().count()
        } else {
            textutil::byte_to_char(&extracted, byte_pos - base)
        }
    }
}

/// 按范围取子串；越界时收缩到有效范围（文末未闭合的块，其 content 可能指向文本之外）。
fn slice_clamped<'a>(text: &'a str, range: &Range<usize>) -> &'a str {
    let start = textutil::clamp_boundary(text, range.start.min(text.len()));
    let end = textutil::clamp_boundary(text, range.end.min(text.len()).max(start));
    &text[start..end]
}

fn strip_one_quote_prefix(line: &str) -> &str {
    let t = line.trim_start_matches(' ');
    match t.strip_prefix('>') {
        Some(rest) => rest.strip_prefix(' ').unwrap_or(rest),
        None => line,
    }
}

/// 引用块：可编辑文本的行内字节偏移 -> 整个块文本内的字节偏移。
pub(crate) fn quote_byte_pos(full: &str, extracted: &str, byte: usize) -> usize {
    let mut remaining = byte;
    let mut full_off = 0usize;
    for (fl, el) in full.split('\n').zip(extracted.split('\n')) {
        let prefix = fl.len() - strip_one_quote_prefix(fl).len();
        if remaining <= el.len() {
            return full_off + prefix + remaining;
        }
        remaining -= el.len() + 1;
        full_off += fl.len() + 1;
    }
    full_off.min(full.len())
}

fn quote_char_idx(full: &str, extracted: &str, byte: usize) -> usize {
    let mut chars = 0usize;
    let mut full_off = 0usize;
    for (fl, el) in full.split('\n').zip(extracted.split('\n')) {
        let line_len = fl.len();
        if byte <= full_off + line_len + 1 {
            let prefix = line_len - strip_one_quote_prefix(fl).len();
            let within = byte.saturating_sub(full_off + prefix).min(el.len());
            return chars + textutil::byte_to_char(el, within);
        }
        chars += el.chars().count() + 1;
        full_off += line_len + 1;
    }
    chars.min(extracted.chars().count())
}

/// 任务标记 `- [ ] ` 的长度；不是任务项则为 0。
fn task_prefix_len(content: &str) -> usize {
    let b = content.as_bytes();
    if b.len() >= 4 && b[0] == b'[' && matches!(b[1], b' ' | b'x' | b'X') && b[2] == b']' && b[3] == b' ' {
        4
    } else {
        0
    }
}

fn parse_task(content: &str) -> Option<bool> {
    if task_prefix_len(content) == 0 {
        return None;
    }
    Some(content.as_bytes()[1] != b' ')
}

/// 去掉引用块每一行的 `> ` 前缀。
fn strip_quote_prefixes(raw: &str) -> String {
    raw.split('\n').map(strip_one_quote_prefix).collect::<Vec<_>>().join("\n")
}

// ---------------------------------------------------------------------------
// 行级识别
// ---------------------------------------------------------------------------

/// 行首空格数。
fn indent_of(line: &str) -> usize {
    line.chars().take_while(|&c| c == ' ').count()
}

/// 解析围栏代码块起始行。返回 (围栏字符, 长度, info string)。
fn parse_fence(line: &str) -> Option<(char, usize, &str)> {
    let indent = indent_of(line);
    if indent > 3 {
        return None;
    }
    let t = &line[indent..];
    let c0 = t.chars().next()?;
    if c0 != '`' && c0 != '~' {
        return None;
    }
    let n = t.chars().take_while(|&c| c == c0).count();
    if n < 3 {
        return None;
    }
    let info = t[n..].trim();
    if c0 == '`' && info.contains('`') {
        return None;
    }
    Some((c0, n, info))
}

fn is_closing_fence(line: &str, ch: char, len: usize) -> bool {
    let t = line.trim_start_matches(' ');
    if line.len() - t.len() > 3 {
        return false;
    }
    let n = t.chars().take_while(|&c| c == ch).count();
    n >= len && t[n..].trim().is_empty()
}

/// 解析 ATX 标题行，返回 (级别, 行内内容范围)。
fn parse_atx(line: &str) -> Option<(u8, Range<usize>)> {
    let indent = indent_of(line);
    if indent > 3 {
        return None;
    }
    let t = &line[indent..];
    let hashes = t.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &t[hashes..];
    if !(rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t')) {
        return None;
    }
    let body = &line[indent + hashes..];
    let start = indent + hashes + (body.len() - body.trim_start().len());
    let mut end = line.trim_end().len().max(start);
    let trimmed = &line[start..end];
    if !trimmed.is_empty() && trimmed.chars().all(|c| c == '#') {
        // "### ###" / "# #"：只有闭合序列，内容为空
        end = start;
    } else if let Some(pos) = trimmed.rfind(" #") {
        // 闭合的 # 序列：形如 " ###"
        if trimmed[pos + 2..].chars().all(|c| c == '#') {
            end = start + pos + 1;
        }
    }
    while end > start && line[..end].ends_with(' ') {
        end -= 1;
    }
    Some((hashes as u8, start..end))
}

/// 解析列表项标记行，返回 (缩进, 标记, 内容起始列)。
/// 顶层列表项缩进必须 ≤ 3；`nested` 为 true 时允许任意缩进（嵌套子项）。
fn parse_list_marker(line: &str, nested: bool) -> Option<(usize, ListMarker, usize)> {
    // 分隔线优先于列表项（CommonMark：`- a` 下面的 `---` 是分隔线而不是空列表项）
    if is_thematic_break(line) {
        return None;
    }
    let indent = indent_of(line);
    if indent > 3 && !nested {
        return None;
    }
    let t = &line[indent..];
    let first = t.chars().next()?;
    let space_after = |rest: &str| rest.chars().take_while(|c| *c == ' ' || *c == '\t').count();
    let ok_after = |rest: &str| rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t');
    if matches!(first, '-' | '*' | '+') && ok_after(&t[1..]) {
        let content_col = indent + 1 + space_after(&t[1..]);
        return Some((indent, ListMarker::Bullet(first), content_col));
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..=9).contains(&digits) {
        let rest = &t[digits..];
        let d = rest.chars().next()?;
        if (d == '.' || d == ')') && ok_after(&rest[1..]) {
            let sp = space_after(&rest[1..]);
            let n: u64 = t[..digits].parse().ok()?;
            return Some((indent, ListMarker::Number { start: n, delim: d }, indent + digits + 1 + sp));
        }
    }
    None
}

fn is_thematic_break(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 3 {
        return false;
    }
    let c0 = t.chars().next().unwrap();
    if !matches!(c0, '-' | '*' | '_') {
        return false;
    }
    let mut count = 0;
    for c in t.chars() {
        if c == c0 {
            count += 1;
        } else if c != ' ' && c != '\t' {
            return false;
        }
    }
    count >= 3
}

/// Setext 标题下划线：`===` -> 1 级，`---` -> 2 级。
fn parse_setext(line: &str) -> Option<u8> {
    if indent_of(line) > 3 {
        return None;
    }
    let t = line.trim();
    let c0 = t.chars().next()?;
    let n = t.chars().take_while(|&c| c == c0).count();
    if n != t.len() || n == 0 {
        return None;
    }
    match c0 {
        '=' => Some(1),
        '-' => Some(2),
        _ => None,
    }
}

/// 表格分隔行：`| --- | :---: |`（必须含 `|`）。
fn is_table_delim(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('|') || !t.contains('-') {
        return false;
    }
    if !t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t')) {
        return false;
    }
    let cells: Vec<&str> = t.trim_matches('|').split('|').collect();
    cells.iter().all(|c| {
        let c = c.trim().trim_matches(':');
        !c.is_empty() && c.chars().all(|x| x == '-')
    })
}

fn is_html_block_start(line: &str) -> bool {
    let t = line.trim_start();
    if !t.starts_with('<') {
        return false;
    }
    if t.starts_with("<!--") || t.starts_with("<?") || t.starts_with("<!") {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    const RAW: &[&str] = &["<script", "<pre", "<style", "<textarea"];
    const TAGS: &[&str] = &[
        "<address", "<article", "<aside", "<base", "<basefont", "<blockquote", "<body", "<caption",
        "<center", "<col", "<colgroup", "<dd", "<details", "<dialog", "<dir", "<div", "<dl", "<dt",
        "<fieldset", "<figcaption", "<figure", "<footer", "<form", "<frame", "<frameset", "<h1",
        "<h2", "<h3", "<h4", "<h5", "<h6", "<head", "<header", "<hr", "<html", "<iframe", "<legend",
        "<li", "<link", "<main", "<menu", "<menuitem", "<nav", "<noframes", "<ol", "<optgroup",
        "<option", "<p", "<param", "<search", "<section", "<summary", "<table", "<tbody", "<td",
        "<tfoot", "<th", "<thead", "<title", "<tr", "<track", "<ul",
    ];
    if RAW.iter().any(|r| lower.starts_with(r)) {
        return true;
    }
    let is_tag = |s: &str| {
        TAGS.iter().any(|tag| {
            s.starts_with(tag)
                && s[tag.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| c == '>' || c == ' ' || c == '/' || c == '\t')
        })
    };
    is_tag(&lower) || (lower.starts_with("</") && is_tag(&lower[1..]))
}

/// 该行是否会开始一个新块（打断段落，或结束列表项的惰性续行）。需要它的下一行才能判断表格。
fn starts_new_block(line: &str, next: Option<&str>) -> bool {
    if indent_of(line) >= 4 || line.starts_with('\t') {
        return false;
    }
    parse_atx(line).is_some()
        || parse_fence(line).is_some()
        || line.trim_start().starts_with('>')
        || line.trim_start().starts_with("$$")
        || is_thematic_break(line)
        || is_html_block_start(line)
        || (line.contains('|') && next.is_some_and(is_table_delim))
}

fn interrupts_paragraph(line: &str, next: Option<&str>) -> bool {
    starts_new_block(line, next) || parse_list_marker(line, false).is_some()
}

// ---------------------------------------------------------------------------
// 切分
// ---------------------------------------------------------------------------

fn push(out: &mut Vec<Block>, kind: BlockKind, span: Range<usize>, content: Range<usize>) {
    out.push(Block { id: BlockId(0), kind, span, content });
}

/// 把全文切成块（块的 id 暂时为 0，由 `assign_ids` 分配）。
pub fn split(text: &str) -> Vec<Block> {
    let lines: Vec<LineSpan> = textutil::line_spans(text);
    let n = lines.len();
    let mut out: Vec<Block> = Vec::new();
    let line = |i: usize| -> &str { &text[lines[i].range()] };
    let mut i = 0usize;

    // front matter
    if n > 0 {
        let t = line(0).trim();
        if t == "---" || t == "+++" {
            if let Some(j) = (1..n).find(|&j| matches!(line(j).trim(), "---" | "+++" | "...")) {
                let cs = lines[0].end + 1;
                let ce = lines[j].start.saturating_sub(1).max(cs);
                push(&mut out, BlockKind::FrontMatter, lines[0].start..lines[j].end, cs..ce);
                i = j + 1;
            }
        }
    }

    while i < n {
        let l = line(i);
        let start = lines[i].start;
        let end = lines[i].end;
        let indent = indent_of(l);
        let trimmed = l.trim();
        let after_next = lines.get(i + 2).map(|s| &text[s.range()]);

        if trimmed.is_empty() {
            push(&mut out, BlockKind::Blank, start..start, start..start);
            i += 1;
            continue;
        }

        // 围栏代码块
        if let Some((ch, len, lang)) = parse_fence(l) {
            let mut j = i + 1;
            while j < n && !is_closing_fence(line(j), ch, len) {
                j += 1;
            }
            let closed = j < n;
            let last = if closed { j } else { n - 1 };
            let cs = (lines[i].end + 1).min(text.len());
            let ce = if closed { lines[j].start.saturating_sub(1) } else { text.len() };
            push(
                &mut out,
                BlockKind::CodeBlock { lang: lang.to_string(), fence: Some(Fence { ch, len, indent }), closed },
                start..lines[last].end,
                cs..ce.max(cs),
            );
            i = last + 1;
            continue;
        }

        // 数学块 $$ ... $$
        if trimmed.starts_with("$$") {
            let rest = &trimmed[2..];
            if rest.trim().contains("$$") {
                // 单行形式：$$ x $$
                // `l` 只是这一行自己的文本：位置先在行内算，再加上行首在全文里的偏移。
                // （曾经这里直接拿全文里的结束位置去切 `l`，公式不在第一行就崩）
                let inner_start = l.find("$$").unwrap() + 2 + (rest.len() - rest.trim_start().len());
                let inner = &l[inner_start..];
                let stop = inner.rfind("$$").map_or(l.len(), |p| inner_start + p).max(inner_start);
                push(&mut out, BlockKind::MathBlock { inline: true, closed: true }, start..end, start + inner_start..start + stop);
                i += 1;
                continue;
            }
            let mut j = i + 1;
            let mut closed = false;
            while j < n {
                if line(j).trim().starts_with("$$") {
                    closed = true;
                    break;
                }
                j += 1;
            }
            let last = if closed { j } else { n - 1 };
            let cs = (lines[i].end + 1).min(text.len());
            let ce = if closed { lines[j].start.saturating_sub(1) } else { text.len() };
            push(
                &mut out,
                BlockKind::MathBlock { inline: !rest.trim().is_empty(), closed },
                start..lines[last].end,
                cs..ce.max(cs),
            );
            i = last + 1;
            continue;
        }

        // ATX 标题
        if let Some((level, content)) = parse_atx(l) {
            push(&mut out, BlockKind::Heading { level }, start..end, start + content.start..start + content.end);
            i += 1;
            continue;
        }

        // 引用块
        if trimmed.starts_with('>') {
            let mut j = i;
            while j + 1 < n && line(j + 1).trim_start().starts_with('>') {
                j += 1;
            }
            let span = start..lines[j].end;
            push(&mut out, BlockKind::Quote, span.clone(), span);
            i = j + 1;
            continue;
        }

        // 分隔线（此处前面不是段落行，所以 --- 不是 setext）
        if is_thematic_break(l) {
            push(&mut out, BlockKind::ThematicBreak, start..end, start..start);
            i += 1;
            continue;
        }

        // 列表项。紧跟在列表项之后、缩进不小于其内容列的行是嵌套子项（允许任意缩进）。
        let nested_ok = match out.last() {
            Some(p) if p.span.end + 1 == start => {
                matches!(p.kind, BlockKind::ListItem { .. }) && indent >= p.content.start - p.span.start
            }
            _ => false,
        };
        if let Some((ind, marker, col)) = parse_list_marker(l, nested_ok) {
            let mut j = i;
            while j + 1 < n {
                let nl = line(j + 1);
                if nl.trim().is_empty() || parse_list_marker(nl, false).is_some() {
                    break;
                }
                let nind = indent_of(nl);
                // 缩进足够、带标记的行是嵌套子项
                if nind >= col && parse_list_marker(nl, true).is_some() {
                    break;
                }
                if nind < col && starts_new_block(nl, lines.get(j + 3).map(|s| &text[s.range()])) {
                    break;
                }
                j += 1;
            }
            let content = start + col..lines[j].end;
            let task = parse_task(&text[content.clone()]);
            push(&mut out, BlockKind::ListItem { indent: ind, marker, task }, start..lines[j].end, content);
            i = j + 1;
            continue;
        }

        // 表格
        if l.contains('|') && i + 1 < n && is_table_delim(line(i + 1)) {
            let mut j = i + 1;
            while j + 1 < n && line(j + 1).contains('|') && !line(j + 1).trim().is_empty() {
                j += 1;
            }
            let span = start..lines[j].end;
            push(&mut out, BlockKind::Table, span.clone(), span);
            i = j + 1;
            continue;
        }

        // HTML 块
        if is_html_block_start(l) {
            let comment = trimmed.starts_with("<!--");
            let lower = trimmed.to_ascii_lowercase();
            let raw_tag = ["<script", "<pre", "<style", "<textarea"]
                .iter()
                .find(|t| lower.starts_with(**t))
                .map(|t| t.to_string());
            let mut j = i;
            while j + 1 < n {
                let nl = line(j + 1);
                if comment {
                    j += 1;
                    if nl.contains("-->") {
                        break;
                    }
                    continue;
                }
                if nl.trim().is_empty() {
                    break;
                }
                j += 1;
                if let Some(tag) = &raw_tag {
                    if nl.to_ascii_lowercase().contains(&format!("</{}", &tag[1..])) {
                        break;
                    }
                }
            }
            let span = start..lines[j].end;
            push(&mut out, BlockKind::HtmlBlock, span.clone(), span);
            i = j + 1;
            continue;
        }

        // 缩进代码块
        if indent >= 4 || l.starts_with('\t') {
            let mut j = i;
            while j + 1 < n {
                let nl = line(j + 1);
                if nl.trim().is_empty() || (indent_of(nl) < 4 && !nl.starts_with('\t')) {
                    break;
                }
                j += 1;
            }
            let span = start..lines[j].end;
            push(&mut out, BlockKind::CodeBlock { lang: String::new(), fence: None, closed: true }, span.clone(), span);
            i = j + 1;
            continue;
        }

        // 段落
        let mut j = i;
        let mut setext: Option<u8> = None;
        while j + 1 < n {
            let nl = line(j + 1);
            if nl.trim().is_empty() {
                break;
            }
            if let Some(level) = parse_setext(nl) {
                setext = Some(level);
                break;
            }
            if interrupts_paragraph(nl, lines.get(j + 3).map(|s| &text[s.range()])) {
                break;
            }
            j += 1;
        }
        if let Some(level) = setext {
            let ce = lines[j].start + line(j).trim_end().len();
            push(&mut out, BlockKind::Heading { level }, start..lines[j + 1].end, start..ce);
            i = j + 2;
        } else {
            let span = start..lines[j].end;
            push(&mut out, BlockKind::Paragraph, span.clone(), span);
            i = j + 1;
        }
        let _ = after_next;
    }
    out
}

/// 编辑后旧块的预期起始位置；与编辑区重叠（位置不可预测）时返回 None。
fn expected_start(p: &Block, edit: Option<&EditSpan>) -> Option<usize> {
    let e = edit?;
    if p.span.start >= e.at + e.old_len {
        Some(p.span.start - e.old_len + e.new_len)
    } else if p.span.end <= e.at {
        Some(p.span.start)
    } else {
        None
    }
}

fn touches_edit(b: &Block, edit: Option<&EditSpan>) -> bool {
    match edit {
        None => true,
        Some(e) => b.span.start < e.at + e.new_len && b.span.end.max(b.span.start) >= e.at,
    }
}

/// 重新切分后给新块分配 id：尽量继承旧块的 id，这样焦点、光标和按块缓存得以保留。
///
/// * `focus`：(聚焦的旧块 id, 该块内光标所在的全文字节位置[新坐标系])。含该位置的新块优先继承
///   聚焦块的 id（回车拆分段落时焦点留在光标所在的那一半）。
/// * 其余块：按编辑位移修正后的起始位置相同者继承；否则按顺序与同样"被编辑触及"的旧块配对；
///   都没有则发新 id。
///
/// 返回继承到聚焦 id 的新块下标。
pub fn assign_ids(
    new: &mut [Block],
    prev: &[Block],
    text: &str,
    next_id: &mut u64,
    focus: Option<(BlockId, usize)>,
    edit: Option<&EditSpan>,
) -> Option<usize> {
    let mut used = vec![false; prev.len()];
    let mut taken = vec![false; new.len()];
    let mut focused_new: Option<usize> = None;

    if let Some((fid, pos)) = focus {
        if let Some(k) = prev.iter().position(|p| p.id == fid) {
            // 空行块的范围是零宽的：光标落在这一行的空白里时，按字节位置匹配不到任何块。
            // 这时按“起点没变”认领新的空行块，否则焦点会跳进别的块，在文档末尾更是整个丢掉
            // 空行块的范围是零宽的：光标落在它所在那一行的空白或行尾时，按字节位置匹配不到任何块。
            // 这时认领“光标所在那一行”的空行块，否则焦点会跳进别的块，在文档末尾更是整个丢掉。
            // 空行上敲了正文（那一行不再是空行块）时不认领：让光标跟着内容走进新段落。
            let blank_claim = if matches!(prev[k].kind, BlockKind::Blank) {
                let line_end = |start: usize| {
                    text[start.min(text.len())..]
                        .find('\n')
                        .map_or(text.len(), |i| start + i)
                };
                let pos = pos.min(text.len());
                new.iter().position(|b| {
                    matches!(b.kind, BlockKind::Blank) && b.span.start <= pos && pos <= line_end(b.span.start)
                })
            } else {
                None
            };
            let hit = blank_claim
                .or_else(|| new.iter().position(|b| b.span.start == pos))
                .or_else(|| new.iter().position(|b| b.span.start <= pos && pos <= b.span.end));
            if let Some(m) = hit {
                new[m].id = fid;
                taken[m] = true;
                used[k] = true;
                focused_new = Some(m);
            }
        }
    }

    // 1) 位置确定的块：起始位置一致
    for (m, b) in new.iter_mut().enumerate() {
        if taken[m] {
            continue;
        }
        if let Some(k) = prev
            .iter()
            .enumerate()
            .find(|(k, p)| !used[*k] && expected_start(p, edit) == Some(b.span.start))
            .map(|(k, _)| k)
        {
            used[k] = true;
            taken[m] = true;
            b.id = prev[k].id;
        }
    }

    // 2) 被编辑触及的块：按顺序配对
    let amb_new: Vec<usize> = (0..new.len()).filter(|&m| !taken[m] && touches_edit(&new[m], edit)).collect();
    let old_as_new = edit.map(|e| EditSpan { at: e.at, old_len: e.new_len, new_len: e.old_len });
    let amb_old: Vec<usize> = (0..prev.len())
            .filter(|&k| !used[k] && touches_edit(&prev[k], old_as_new.as_ref()))
            .collect();
        let mut amb_old = amb_old.into_iter();
    for m in amb_new {
        if let Some(k) = amb_old.next() {
            used[k] = true;
            taken[m] = true;
            new[m].id = prev[k].id;
        }
    }

    for (m, b) in new.iter_mut().enumerate() {
        if !taken[m] {
            b.id = BlockId(*next_id);
            *next_id += 1;
        }
    }
    focused_new
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(b: &Block) -> String {
        match &b.kind {
            BlockKind::Heading { level } => format!("H{level}"),
            BlockKind::Blank => "B".into(),
            BlockKind::Paragraph => "P".into(),
            BlockKind::ListItem { indent, task, .. } => format!("L{indent}{task:?}"),
            BlockKind::Quote => "Q".into(),
            BlockKind::CodeBlock { lang, closed, .. } => format!("C[{lang}]{closed}"),
            BlockKind::ThematicBreak => "HR".into(),
            BlockKind::Table => "T".into(),
            other => format!("{other:?}"),
        }
    }

    fn fresh(text: &str) -> Vec<Block> {
        let mut v = split(text);
        assign_ids(&mut v, &[], "", &mut 100, None, None);
        v
    }

    #[test]
    fn basic_blocks() {
        let t = "# 标题\n\n第一段\n第二行\n\n- a\n- b\n\n> 引用\n\n```rust\nfn main() {}\n```\n\n---\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let bs = split(t);
        let k: Vec<String> = bs.iter().map(tag).collect();
        assert_eq!(
            k,
            vec!["H1", "B", "P", "B", "L0None", "L0None", "B", "Q", "B", "C[rust]true", "B", "HR", "B", "T", "B"]
        );
        assert_eq!(&t[bs[2].span.clone()], "第一段\n第二行");
        assert_eq!(&t[bs[0].content.clone()], "标题");
        assert_eq!(&t[bs[9].content.clone()], "fn main() {}");
        assert_eq!(&t[bs[5].content.clone()], "b");
    }

    #[test]
    fn task_and_nested_list() {
        let t = "- [ ] 买牛奶\n- [x] 已完成\n  - 子项\n    - 更深\n- 续\n";
        let bs = split(t);
        assert!(matches!(bs[0].kind, BlockKind::ListItem { task: Some(false), .. }));
        assert!(matches!(bs[1].kind, BlockKind::ListItem { task: Some(true), .. }));
        assert!(matches!(bs[2].kind, BlockKind::ListItem { indent: 2, task: None, .. }));
        assert!(matches!(bs[3].kind, BlockKind::ListItem { indent: 4, task: None, .. }));
        assert!(matches!(bs[4].kind, BlockKind::ListItem { indent: 0, task: None, .. }));
        assert_eq!(&t[bs[2].span.clone()], "  - 子项");
        assert_eq!(bs[0].extract(t), "买牛奶");
        assert_eq!(bs[0].render(&bs[0].extract(t)), "- [ ] 买牛奶");
    }

    #[test]
    fn list_continuation_lines() {
        let t = "- a\n续行\n\n- b\n";
        let bs = split(t);
        assert_eq!(bs.len(), 4); // 末尾的换行算一个空行块
        assert_eq!(&t[bs[0].span.clone()], "- a\n续行");
        assert_eq!(&t[bs[2].span.clone()], "- b");
        assert!(matches!(bs[0].kind, BlockKind::ListItem { .. }));
    }

    #[test]
    fn setext_quote_math_html() {
        let bs = split("标题\n===\n正文\n---\n");
        assert_eq!(bs[0].kind, BlockKind::Heading { level: 1 });
        assert_eq!(bs[1].kind, BlockKind::Heading { level: 2 });

        let t = "> a\n> b\n\n$$\nx=y\n$$\n\n<!-- 注释\n结束 -->\n";
        let bs = split(t);
        assert_eq!(bs[0].kind, BlockKind::Quote);
        assert_eq!(&t[bs[0].span.clone()], "> a\n> b");
        assert_eq!(bs[0].extract(t), "a\nb");
        assert_eq!(bs[1].kind, BlockKind::Blank);
        assert!(matches!(bs[2].kind, BlockKind::MathBlock { inline: false, closed: true }));
        assert_eq!(&t[bs[2].content.clone()], "x=y");
        assert_eq!(bs[4].kind, BlockKind::HtmlBlock);
        assert_eq!(&t[bs[4].span.clone()], "<!-- 注释\n结束 -->");
    }

    #[test]
    fn misc_edges() {
        let bs = split("```\nabc");
        assert!(matches!(bs[0].kind, BlockKind::CodeBlock { closed: false, .. }));
        assert_eq!(bs[0].extract("```\nabc"), "abc");

        let bs = split("---\ntitle: x\n---\n\n正文");
        assert_eq!(bs[0].kind, BlockKind::FrontMatter);
        assert_eq!(bs[0].extract("---\ntitle: x\n---\n\n正文"), "title: x");
        assert_eq!(bs[2].kind, BlockKind::Paragraph);

        assert_eq!(split("### ###")[0].extract("### ###"), "");
        assert_eq!(split("# abc #")[0].extract("# abc #"), "abc");
        assert_eq!(split("# C# 教程")[0].extract("# C# 教程"), "C# 教程");

        let bs = split("$$E=mc^2$$");
        assert_eq!(bs[0].extract("$$E=mc^2$$"), "E=mc^2");

        assert!(matches!(split("- [x]abc")[0].kind, BlockKind::ListItem { task: None, .. }));
        assert_eq!(split("").len(), 1);
        assert_eq!(split("---")[0].kind, BlockKind::ThematicBreak);
    }

    #[test]
    fn render_roundtrip() {
        for t in ["> a\n>\n> b", "1) hi", "```\nlet a = 1;\n```"] {
            let bs = split(t);
            assert_eq!(bs[0].render(&bs[0].extract(t)), t, "roundtrip failed for {t:?}");
        }
        let bs = split("$$\nx\n$$");
        assert_eq!(bs[0].render(&bs[0].extract("$$\nx\n$$")), "$$\nx\n$$");
    }

    #[test]
    fn single_line_math_anywhere_in_the_document() {
        // 曾经这里会崩：单行公式拿“这一行在全文里的结束位置”去切“这一行自己的文本”，
        // 只有整篇文档就这一行时两个数字才碰巧相等；内容范围也错写成了行内相对位置。
        let t = "正文\n\n  $$a+b$$\n\n$$$$\n后面";
        let bs = split(t);
        let math = bs.iter().find(|b| matches!(b.kind, BlockKind::MathBlock { inline: true, closed: true })).expect("inline math block");
        assert_eq!(&t[math.span.clone()], "  $$a+b$$");
        assert_eq!(math.extract(t), "a+b");
        assert_eq!(math.render(&math.extract(t)), "$$a+b$$");
        let empty = bs.iter().filter(|b| matches!(b.kind, BlockKind::MathBlock { inline: true, .. })).nth(1).expect("$$$$ block");
        assert_eq!(&t[empty.span.clone()], "$$$$");
        assert_eq!(empty.extract(t), "");

        // 在第一行之后输入 $$x$$（最常见的写法）
        let t = "\n$$x$$";
        let bs = split(t);
        assert_eq!(&t[bs[1].span.clone()], "$$x$$");
        assert_eq!(bs[1].extract(t), "x");
    }
    #[test]
    fn quote_cursor_mapping() {
        let t = "> 你好\n> 世界\n>";
        let bs = split(t);
        let ex = bs[0].extract(t).to_string();
        // 可编辑文本 "你好\n世界\n"：第 3 个字符是换行，"世" 是第 4 个
        assert_eq!(bs[0].byte_pos(t, &ex, 3), "> 你好\n> ".len());
        assert_eq!(bs[0].char_idx_at(t, "> 你好\n> ".len()), 3);
        assert_eq!(bs[0].char_idx_at(t, t.len()), ex.chars().count());
        assert_eq!(bs[0].char_idx_at(t, 0), 0);
    }

    #[test]
    fn prefix_lens() {
        assert_eq!(BlockKind::Heading { level: 2 }.prefix_len(), 3);
        assert_eq!(BlockKind::Quote.prefix_len(), 2);
        assert_eq!(
            BlockKind::ListItem { indent: 1, marker: ListMarker::Number { start: 12, delim: '.' }, task: Some(false) }.prefix_len(),
            1 + 3 + 1 + 4
        );
    }

    #[test]
    fn enter_in_middle_focuses_second_half() {
        // 段落内回车后全文是 "abc\n\ndef"，光标在新段落开头（字节 5）
        let prev = fresh("abcdef");
        let fid = prev[0].id;
        let mut newb = split("abc\n\ndef");
        let m = assign_ids(&mut newb, &prev, "", &mut 1000, Some((fid, 5)), Some(&EditSpan { at: 0, old_len: 6, new_len: 8 }));
        assert_eq!(m, Some(2));
        assert_eq!(newb[2].id, fid);
        assert_ne!(newb[0].id, fid);
    }

    #[test]
    fn ids_stable_across_shift() {
        let prev = fresh("a\n\nb\n\nc");
        let mut newb = split("a\nb\n\nc");
        assign_ids(&mut newb, &prev, "", &mut 100, None, Some(&EditSpan { at: 2, old_len: 1, new_len: 0 }));
        assert_eq!(newb[0].id, prev[0].id);
        assert_eq!(newb[2].id, prev[4].id);
        let mut same = split("a\n\nb\n\nc");
        assign_ids(&mut same, &prev, "", &mut 100, None, None);
        for (x, y) in same.iter().zip(prev.iter()) {
            assert_eq!(x.id, y.id);
        }
    }
}