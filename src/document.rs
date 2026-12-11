//! 文档模型：全文 + 派生的块列表 + 文件状态，以及全部块级编辑操作。
//!
//! 编辑操作不依赖 UI 框架：它们修改全文、重新切分，并返回"应聚焦的块与光标"，
//! 由界面层去落实。

use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::block::{self, Block, BlockId, BlockKind, ListMarker};
use crate::textutil::{self, char_to_byte, Stats};

/// 一次编辑操作的结果。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EditResult {
    /// 全文是否发生了变化
    pub changed: bool,
    /// 编辑后应聚焦的块及光标（可编辑文本里的字符索引）
    pub focus: Option<(BlockId, usize)>,
}

impl EditResult {
    pub const NONE: EditResult = EditResult { changed: false, focus: None };

    pub fn focus_on(id: BlockId, cursor: usize) -> Self {
        EditResult { changed: true, focus: Some((id, cursor)) }
    }

    /// 只移动焦点、不改变文本
    pub fn move_to(id: BlockId, cursor: usize) -> Self {
        EditResult { changed: false, focus: Some((id, cursor)) }
    }
}

pub struct Document {
    pub text: String,
    pub blocks: Vec<Block>,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    /// 原文件使用 CRLF 行尾（保存时还原）
    pub crlf: bool,
    /// 文本版本号，每次变化 +1
    pub version: u64,
    pub saved_version: u64,
    /// 上次读写文件时的修改时间，用于检测外部修改
    pub disk_mtime: Option<SystemTime>,
    next_id: u64,
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn content_offset(kind: &BlockKind, rendered: &str, new: &str, cursor_char: usize) -> usize {
    let cursor = char_to_byte(new, cursor_char);
    let prefix = match kind {
        BlockKind::Quote => return block::quote_byte_pos(rendered, new, cursor),
        BlockKind::CodeBlock { lang, fence: Some(f), .. } => f.indent + f.len * f.ch.len_utf8() + lang.len() + 1,
        BlockKind::MathBlock { inline, .. } => {
            if *inline {
                rendered.len() - new.len() - 2
            } else {
                3
            }
        }
        BlockKind::FrontMatter => 4,
        other => other.prefix_len(),
    };
    prefix + cursor
}

impl Document {
    pub fn from_text(text: String, path: Option<PathBuf>) -> Self {
        let (text, _) = textutil::normalize_newlines(&text);
        let mut doc = Document {
            text,
            blocks: Vec::new(),
            path,
            dirty: false,
            crlf: false,
            version: 0,
            saved_version: 0,
            disk_mtime: None,
            next_id: 1,
        };
        doc.blocks = block::split(&doc.text);
        let mut n = 1;
        block::assign_ids(&mut doc.blocks, &[], &doc.text, &mut n, None, None);
        doc.next_id = n;
        doc
    }

    pub fn new_untitled() -> Self {
        Self::from_text(String::new(), None)
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let bytes = fs::read(path)?;
        if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "暂不支持 UTF-16 编码，请先另存为 UTF-8"));
        }
        let s = std::str::from_utf8(&bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "不是 UTF-8 编码的文本文件"))?;
        let (text, crlf) = textutil::normalize_newlines(textutil::strip_bom(s));
        let mut doc = Self::from_text(text, Some(path.to_path_buf()));
        doc.crlf = crlf;
        doc.disk_mtime = file_mtime(path);
        Ok(doc)
    }

    pub fn save(&mut self) -> io::Result<()> {
        let Some(path) = self.path.clone() else {
            return Err(io::Error::new(io::ErrorKind::NotFound, "文档还没有保存路径"));
        };
        let version = self.version;
        let mtime = Self::write_to(&self.text, &path, self.crlf)?;
        self.mark_saved(version, mtime);
        Ok(())
    }

    /// 把 `text` 写到 `path`：先写旁边的临时文件，再改名顶替。写到一半断电、崩溃都不会损坏原文件。
    /// 成功后返回文件新的修改时间。
    pub fn write_to(text: &str, path: &Path, crlf: bool) -> io::Result<SystemTime> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                let _ = fs::create_dir_all(dir);
            }
        }
        let out = if crlf { text.replace('\n', "\r\n") } else { text.to_owned() };
        let mut tmp_name = path.as_os_str().to_os_string();
        tmp_name.push(".rumd-tmp");
        let tmp = PathBuf::from(tmp_name);
        fs::write(&tmp, out.as_bytes())?;
        // 目标被别的程序占着时改名会失败，那就退回成直接写
        if fs::rename(&tmp, path).is_err() {
            if let Err(e) = fs::write(path, out.as_bytes()) {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
            let _ = fs::remove_file(&tmp);
        }
        file_mtime(path).ok_or_else(|| io::Error::new(io::ErrorKind::Other, "读取不到保存后的文件时间"))
    }

    /// 后台保存完成了。发出去之后用户没再改过（版本号对得上）才算保存成功；
    /// 改过了就保持“已修改”，因为磁盘上的内容确实落后于编辑器。
    pub fn mark_saved(&mut self, version: u64, mtime: SystemTime) -> bool {
        self.disk_mtime = Some(mtime);
        if self.version == version {
            self.saved_version = version;
            self.dirty = false;
            return true;
        }
        false
    }

    /// 从磁盘重新读取（放弃未保存的修改）。
    pub fn reload(&mut self) -> io::Result<()> {
        let Some(path) = self.path.clone() else { return Ok(()) };
        let fresh = Document::open(&path)?;
        *self = fresh;
        Ok(())
    }

    /// 文件是否在磁盘上被其它程序修改。
    pub fn changed_on_disk(&self) -> bool {
        let (Some(path), Some(t)) = (&self.path, self.disk_mtime) else { return false };
        file_mtime(path).is_some_and(|m| m != t)
    }

    /// 文件现在在磁盘上的修改时间（没有路径或读不到时为 None）。
    pub fn mtime_on_disk(&self) -> Option<SystemTime> {
        self.path.as_deref().and_then(file_mtime)
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "未命名.md".to_string())
    }

    pub fn dir(&self) -> Option<PathBuf> {
        self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf)
    }

    pub fn stats(&self) -> Stats {
        Stats::of(&self.text)
    }

    pub fn block_index(&self, id: BlockId) -> Option<usize> {
        self.blocks.iter().position(|b| b.id == id)
    }

    pub fn block(&self, id: BlockId) -> Option<&Block> {
        self.blocks.iter().find(|b| b.id == id)
    }

    /// 包含该字节位置的块；没有则取其后最近的块。
    pub fn block_at_byte(&self, byte: usize) -> Option<usize> {
        let hit = self.blocks.iter().rposition(|b| b.span.start <= byte && byte <= b.span.end);
        hit.or_else(|| self.blocks.iter().position(|b| b.span.start >= byte))
            // 光标可以停在全文末尾（最后一块常常是零宽的空行块），这时落到最后一个块
            .or_else(|| if self.blocks.is_empty() { None } else { Some(self.blocks.len() - 1) })
    }

    /// 大纲：所有标题 (块 id, 级别, 源码文本)。
    pub fn headings(&self) -> Vec<(BlockId, u8, String)> {
        self.blocks
            .iter()
            .filter_map(|b| b.heading_level().map(|l| (b.id, l, b.extract(&self.text).to_string())))
            .collect()
    }

    // -----------------------------------------------------------------------
    // 基础设施
    // -----------------------------------------------------------------------

    fn apply(&mut self, start: usize, end: usize, s: &str, focus: Option<(BlockId, usize)>) -> Option<usize> {
        self.text.replace_range(start..end, s);
        self.version += 1;
        self.dirty = true;
        let edit = block::EditSpan { at: start, old_len: end - start, new_len: s.len() };
        self.resplit(Some(edit), focus)
    }

    /// 重新切分全文并继承块 id。`focus` = (聚焦块 id, 光标的全文字节位置)。
    pub fn resplit(&mut self, edit: Option<block::EditSpan>, focus: Option<(BlockId, usize)>) -> Option<usize> {
        let mut new = block::split(&self.text);
        let r = block::assign_ids(&mut new, &self.blocks, &self.text, &mut self.next_id, focus, edit.as_ref());
        self.blocks = new;
        r
    }

    /// 整体替换文本（例如源码模式）。
    pub fn set_text(&mut self, text: String) {
        let (text, _) = textutil::normalize_newlines(&text);
        self.text = text;
        self.version += 1;
        self.dirty = true;
        self.resplit(None, None);
    }

    /// 让焦点落在全文 `byte` 处所在的块上，光标尽量贴近该位置。
    pub fn focus_at(&self, byte: usize) -> EditResult {
        match self.block_at_byte(byte) {
            Some(i) => {
                let b = &self.blocks[i];
                EditResult::focus_on(b.id, b.char_idx_at(&self.text, byte))
            }
            None => EditResult { changed: true, focus: None },
        }
    }

    /// 把块的可编辑文本替换为 `new`，光标落在 `new` 的第 `cursor_char` 个字符处。
    fn rewrite(&mut self, b: &Block, new: &str, cursor_char: usize) -> EditResult {
        let rendered = b.render(new);
        let pos = b.span.start + content_offset(&b.kind, &rendered, new, cursor_char);
        let id = b.id;
        let old_len = b.span.end - b.span.start;
        let start = b.span.start;
        self.text.replace_range(b.span.clone(), &rendered);
        self.version += 1;
        self.dirty = true;
        self.resplit(Some(block::EditSpan { at: start, old_len, new_len: rendered.len() }), Some((id, pos)));
        match self.block(id) {
            Some(nb) => EditResult::focus_on(id, nb.char_idx_at(&self.text, pos)),
            None => self.focus_at(pos),
        }
    }

    /// 新建的围栏代码块 / 数学块自动补全闭合符。
    fn ensure_closed(&mut self, id: BlockId) -> bool {
        let Some(b) = self.block(id).cloned() else { return false };
        let close = match &b.kind {
            BlockKind::CodeBlock { fence: Some(f), closed: false, .. } => {
                format!("\n{}", f.ch.to_string().repeat(f.len))
            }
            BlockKind::MathBlock { closed: false, .. } => "\n$$".to_string(),
            _ => return false,
        };
        self.apply(b.span.end, b.span.end, &close, None);
        true
    }

    /// 空行块里有了内容。空行块只是一个空位置（span 为空，行尾换行不属于任何块），
    /// 直接替换会变成相邻段落的续行。上下是会把它吞成续行的块（段落 / 引用 / 列表项 / HTML 块，
    /// 或后面的段落）时补空行隔开，让它成为独立的一段；块的 id 保持不变。
    fn rewrite_blank(&mut self, b: &Block, new: &str, cursor_char: usize) -> EditResult {
        let Some(idx) = self.block_index(b.id) else { return EditResult::NONE };
        let joins = |k: &BlockKind| {
            matches!(k, BlockKind::Paragraph | BlockKind::Quote | BlockKind::ListItem { .. } | BlockKind::HtmlBlock)
        };
        let before = idx > 0 && joins(&self.blocks[idx - 1].kind);
        let after = idx + 1 < self.blocks.len() && joins(&self.blocks[idx + 1].kind);
        if !before && !after {
            return self.rewrite(b, new, cursor_char);
        }
        let p = b.span.start;
        // 空行连同它的行尾换行一起重写
        let line_end = self.text[p..].find('\n').map_or(self.text.len(), |i| p + i + 1);
        let head = if before { "\n" } else { "" };
        let tail = if after {
            "\n\n"
        } else if line_end > p {
            "\n"
        } else {
            ""
        };
        let caret = p + head.len() + char_to_byte(new, cursor_char);
        self.apply(p, line_end, &format!("{head}{new}{tail}"), Some((b.id, caret)));
        match self.block(b.id) {
            Some(nb) => EditResult::focus_on(b.id, nb.char_idx_at(&self.text, caret)),
            None => self.focus_at(caret),
        }
    }
    /// 回车后若所在块变成了未闭合的围栏（刚输入 ``` 或 $$），补全并让光标进入其中。
    fn after_enter(&mut self, start: usize, result: EditResult) -> EditResult {
        let open = self.blocks.iter().find(|b| b.span.start == start).filter(|b| {
            matches!(
                b.kind,
                BlockKind::CodeBlock { fence: Some(_), closed: false, .. } | BlockKind::MathBlock { closed: false, .. }
            )
        });
        match open {
            Some(b) => {
                let (id, content_start) = (b.id, b.content.start);
                self.ensure_closed(id);
                self.focus_at(content_start)
            }
            None => result,
        }
    }

    fn delete_blank_line(&mut self, i: usize) {
        let Some(b) = self.blocks.get(i) else { return };
        if !b.is_blank() {
            return;
        }
        let p = b.span.start;
        let range = if p < self.text.len() {
            p..p + 1
        } else if p > 0 {
            p - 1..p
        } else {
            return;
        };
        self.apply(range.start, range.end, "", None);
    }

    fn new_item_line(indent: usize, marker: ListMarker) -> String {
        format!("{}{} ", " ".repeat(indent), marker.next().text())
    }

    /// 有序列表中插入新项后，给后续同缩进、同定界符的连续项重新编号。
    fn renumber_following_at(&mut self, start: usize) {
        let Some(first) = self.blocks.iter().find(|b| b.span.start == start) else { return };
        let BlockKind::ListItem { indent, marker: ListMarker::Number { delim, start: n0 }, .. } = first.kind else {
            return;
        };
        let mut jobs: Vec<(BlockId, u64)> = Vec::new();
        let mut next = n0 + 1;
        for b in self.blocks.iter().skip_while(|b| b.id != first.id).skip(1) {
            match b.kind {
                BlockKind::ListItem { indent: bi, marker: ListMarker::Number { delim: d, .. }, .. }
                    if bi == indent && d == delim =>
                {
                    jobs.push((b.id, next));
                    next += 1;
                }
                _ => break,
            }
        }
        // 从后往前改，前面的位置不受影响
        for (id, n) in jobs.into_iter().rev() {
            let Some(b) = self.block(id) else { continue };
            let bytes = self.text.as_bytes();
            let mut i = b.content.start;
            while i > b.span.start && matches!(bytes[i - 1], b' ' | b'\t') {
                i -= 1; // 标记后的空白
            }
            if i == b.span.start || !matches!(bytes[i - 1], b'.' | b')') {
                continue;
            }
            let end_digits = i - 1; // 定界符之前
            let mut from = end_digits;
            while from > b.span.start && bytes[from - 1].is_ascii_digit() {
                from -= 1;
            }
            self.text.replace_range(from..end_digits, &n.to_string());
        }
        self.version += 1;
        self.dirty = true;
        self.resplit(None, None);
    }

    // -----------------------------------------------------------------------
    // 输入
    // -----------------------------------------------------------------------

    /// 聚焦块的文本被编辑后调用。`new` 是编辑框里的新文本，`cursor` 是其中光标的字符索引。
    /// `enter` 表示本次修改由回车触发；`soft_enter`（Shift+回车）插入软换行而不是拆分段落。
    pub fn commit_block(&mut self, id: BlockId, new: &str, cursor: Option<usize>, enter: bool, soft_enter: bool) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        let old = b.extract(&self.text);
        if *old == *new {
            return EditResult::NONE;
        }
        let start = b.span.start;
        let end = b.span.end;
        let cur = cursor.unwrap_or_else(|| new.chars().count());
        let cursor_at_end = cur == new.chars().count();
        let only_newlines = !new.is_empty() && new.chars().all(|c| c == '\n');
        let hard_enter = enter && !soft_enter;
        // 光标紧挨在本次新插入的换行之后
        let cursor_after_newline = hard_enter
            && cur > 0
            && new.as_bytes()[char_to_byte(new, cur) - 1] == b'\n'
            && new.matches('\n').count() > old.matches('\n').count();

        let result = match b.kind {
            BlockKind::ThematicBreak => return EditResult::NONE,
            BlockKind::Blank => {
                if only_newlines {
                    // 空行上回车：下方插入一个新空行
                    self.apply(start, start, "\n", None);
                    return self.focus_at(start + 1);
                }
                self.rewrite_blank(&b, new, cur)
            }
            BlockKind::Paragraph => {
                if only_newlines {
                    // 段落被清空后回车：变成空行，光标到下一空行
                    self.apply(start, end, "\n", None);
                    return self.focus_at(start + 1);
                }
                if cursor_after_newline {
                    self.split_paragraph(&b, new, cur)
                } else {
                    let r = self.rewrite(&b, new, cur);
                    if hard_enter { self.after_enter(start, r) } else { r }
                }
            }
            BlockKind::Quote => {
                if hard_enter && cursor_at_end && only_newlines {
                    // 空引用行上回车：退出引用，变成空段落
                    self.apply(start, end, "", None);
                    return self.focus_at(start);
                }
                if hard_enter && cursor_at_end && new.ends_with("\n\n") {
                    // 引用最后一行（空行）上回车：退出引用，后面新建空段落
                    let body = &new[..new.len() - 1];
                    let rendered = b.render(body);
                    self.apply(start, end, &format!("{rendered}\n"), None);
                    return self.focus_at(start + rendered.len() + 1);
                }
                // 普通回车：写回时自动补 "> "，仍是同一个引用块
                self.rewrite(&b, new, cur)
            }
            BlockKind::ListItem { indent, marker, .. } => {
                if hard_enter && cursor_at_end && only_newlines {
                    // 空列表项上回车：退出列表，变成空段落
                    self.apply(start, end, "", None);
                    return self.focus_at(start);
                }
                if hard_enter && cursor_at_end && new.ends_with('\n') {
                    // 行尾回车：新建下一项
                    let body = &new[..new.len() - 1];
                    let idx = self.block_index(id).unwrap_or(usize::MAX);
                    if *old == *body {
                        // 下方已有同缩进的空列表项：直接把焦点移过去
                        if let Some(nb) = self.blocks.get(idx + 1) {
                            if matches!(nb.kind, BlockKind::ListItem { indent: ni, .. } if ni == indent)
                                && nb.extract(&self.text).is_empty()
                            {
                                return EditResult::move_to(nb.id, 0);
                            }
                        }
                    }
                    let rendered = b.render(body);
                    let item = Self::new_item_line(indent, marker);
                    self.apply(start, end, &format!("{rendered}\n{item}"), None);
                    self.renumber_following_at(start);
                    self.focus_at(start + rendered.len() + 1 + item.len())
                } else if cursor_after_newline {
                    // 行中回车：把光标后的内容拆到新的一项
                    let k = char_to_byte(new, cur) - 1;
                    let head = b.render(&new[..k]);
                    let item = Self::new_item_line(indent, marker);
                    self.apply(start, end, &format!("{head}\n{item}{}", &new[k + 1..]), None);
                    self.renumber_following_at(start);
                    self.focus_at(start + head.len() + 1 + item.len())
                } else {
                    self.rewrite(&b, new, cur)
                }
            }
            _ => self.rewrite(&b, new, cur),
        };

        if let Some((fid, _)) = result.focus {
            self.ensure_closed(fid);
        }
        result
    }

    /// 用 `new` 替换块的**完整源码**（含 `# `、`> `、围栏这些结构标记），光标落在 `new` 的第
    /// `cursor_char` 个字符处。用于代码块这类"聚焦时显示完整源码"的块；重新切分后块的类型可能变了
    /// （比如把 ```rust 改成 ```python，或者删掉围栏变成段落），返回的焦点按新块计算。
    pub fn commit_source(&mut self, id: BlockId, new: &str, cursor_char: usize) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        let end = textutil::clamp_boundary(&self.text, b.span.end.min(self.text.len()));
        let start = textutil::clamp_boundary(&self.text, b.span.start.min(end));
        if &self.text[start..end] == new {
            return EditResult::NONE;
        }
        let pos = start + char_to_byte(new, cursor_char.min(new.chars().count()));
        self.apply(start, end, new, Some((id, pos)));
        match self.block(id) {
            Some(nb) => EditResult::focus_on(id, nb.char_idx_at(&self.text, pos)),
            None => self.focus_at(pos),
        }
    }

    /// 段落内回车：拆成两个段落（中间补空行），光标留在后半段开头。
    fn split_paragraph(&mut self, b: &Block, new: &str, cur: usize) -> EditResult {
        let k = char_to_byte(new, cur) - 1;
        let (left, right) = (&new[..k], &new[k + 1..]);
        let (start, end) = (b.span.start, b.span.end);
        let result = if right.is_empty() {
            // 段尾回车
            let next_blank = self
                .blocks
                .get(self.block_index(b.id).unwrap_or(usize::MAX) + 1)
                .is_some_and(Block::is_blank);
            if next_blank {
                // 下方已有空行：不再新增
                if left != &*b.extract(&self.text) {
                    self.apply(start, end, left, None);
                }
                return self.focus_at(start + left.len() + 1);
            }
            self.apply(start, end, new, None);
            self.focus_at(start + new.len())
        } else {
            let text_new = format!("{left}\n\n{right}");
            let pos = if left.is_empty() { start } else { start + left.len() + 2 };
            self.apply(start, end, &text_new, None);
            self.focus_at(pos)
        };
        self.after_enter(start, result)
    }

    /// 单行块（标题）末尾回车：在其后新建空段落。
    pub fn enter_after_block(&mut self, id: BlockId) -> EditResult {
        let Some(idx) = self.block_index(id) else { return EditResult::NONE };
        let b = self.blocks[idx].clone();
        if let Some(next) = self.blocks.get(idx + 1) {
            if next.is_blank() {
                return EditResult::move_to(next.id, 0);
            }
        }
        self.apply(b.span.end, b.span.end, "\n", None);
        self.focus_at(b.span.end + 1)
    }

    /// 在块之后新建一个空段落（代码块内按 Ctrl+回车 / 下方向键时使用）。
    pub fn paragraph_after(&mut self, id: BlockId) -> EditResult {
        self.enter_after_block(id)
    }

    /// 文档末尾没有空行时补一个，供点击正文下方空白处时定位光标。
    pub fn blank_at_end(&mut self) -> EditResult {
        match self.blocks.last().cloned() {
            Some(b) if b.is_blank() => EditResult::move_to(b.id, 0),
            Some(_) => {
                let at = self.text.len();
                self.apply(at, at, "\n", None);
                self.focus_at(at + 1)
            }
            None => EditResult::NONE,
        }
    }

    // -----------------------------------------------------------------------
    // 退格 / 删除 / 降级 / 缩进
    // -----------------------------------------------------------------------

    /// 光标在块首时按退格。
    pub fn backspace_at_start(&mut self, id: BlockId) -> EditResult {
        let Some(idx) = self.block_index(id) else { return EditResult::NONE };
        let b = self.blocks[idx].clone();
        if !b.is_editable() {
            return EditResult::NONE;
        }
        let cur = b.extract(&self.text).to_string();
        if !cur.is_empty() {
            if idx == 0 {
                return self.demote(id);
            }
            let prev = self.blocks[idx - 1].clone();
            match prev.kind {
                BlockKind::Blank => {
                    // 删除上方的空行
                    let p = prev.span.start;
                    self.delete_blank_line(idx - 1);
                    self.focus_at(p)
                }
                BlockKind::Paragraph
                | BlockKind::Heading { .. }
                | BlockKind::Quote
                | BlockKind::ListItem { .. }
                | BlockKind::CodeBlock { .. }
                | BlockKind::MathBlock { .. }
                | BlockKind::HtmlBlock
                | BlockKind::Table => {
                    // 并入上一块
                    let prev_text = prev.extract(&self.text).to_string();
                    let join = prev_text.chars().count();
                    let rendered = prev.render(&format!("{prev_text}{cur}"));
                    self.apply(prev.span.start, b.span.end, &rendered, None);
                    EditResult::focus_on(prev.id, join)
                }
                _ => self.demote(id),
            }
        } else if !b.is_blank() {
            self.demote(id)
        } else if idx == 0 {
            EditResult::NONE
        } else {
            // 空行上退格：删除本行，光标回到上一块
            let prev = self.blocks[idx - 1].clone();
            if !prev.is_editable() {
                return EditResult::NONE;
            }
            let cursor = prev.extract(&self.text).chars().count();
            self.delete_blank_line(idx);
            EditResult::focus_on(prev.id, cursor)
        }
    }

    /// 光标在块尾时按 Delete。
    pub fn delete_at_end(&mut self, id: BlockId) -> EditResult {
        let Some(idx) = self.block_index(id) else { return EditResult::NONE };
        let b = self.blocks[idx].clone();
        if !b.is_editable() {
            return EditResult::NONE;
        }
        let cur = b.extract(&self.text).to_string();
        let cursor = cur.chars().count();
        let Some(next) = self.blocks.get(idx + 1).cloned() else {
            return EditResult::NONE;
        };
        match next.kind {
            BlockKind::Blank => {
                self.delete_blank_line(idx + 1);
                EditResult::focus_on(id, cursor)
            }
            BlockKind::Paragraph
            | BlockKind::Heading { .. }
            | BlockKind::Quote
            | BlockKind::ListItem { .. }
            | BlockKind::CodeBlock { .. }
            | BlockKind::MathBlock { .. }
            | BlockKind::HtmlBlock
            | BlockKind::Table => {
                let mut merged = cur;
                if b.is_code_like() && !merged.is_empty() && !merged.ends_with('\n') {
                    merged.push('\n');
                }
                merged.push_str(&next.extract(&self.text));
                let rendered = b.render(&merged);
                self.apply(b.span.start, next.span.end, &rendered, None);
                EditResult::focus_on(id, cursor)
            }
            _ => EditResult::NONE,
        }
    }

    /// 取消块的行级格式：标题/引用/顶层列表项 -> 段落，缩进的列表项 -> 减少一级缩进。
    pub fn demote(&mut self, id: BlockId) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        let cur = b.extract(&self.text).to_string();
        let start = b.span.start;
        match b.kind {
            BlockKind::Heading { .. } | BlockKind::Quote => {
                self.apply(start, b.span.end, &cur, None);
                self.focus_at(start)
            }
            BlockKind::ListItem { indent, .. } if indent > 0 => self.indent_item(id, false),
            BlockKind::ListItem { .. } => {
                self.apply(start, b.span.end, &cur, None);
                self.focus_at(start)
            }
            _ => EditResult::NONE,
        }
    }

    /// 列表项缩进（`more` = Tab，否则 Shift+Tab）。
    pub fn indent_item(&mut self, id: BlockId, more: bool) -> EditResult {
        let Some(idx) = self.block_index(id) else { return EditResult::NONE };
        let BlockKind::ListItem { indent, .. } = self.blocks[idx].kind else {
            return EditResult::NONE;
        };
        let start = self.blocks[idx].span.start;
        let target = if more {
            // 只有紧跟在一个列表项后面、且其内容列大于当前缩进时才能缩进
            let Some(prev) = idx.checked_sub(1).and_then(|i| self.blocks.get(i)) else { return EditResult::NONE };
            if !prev.kind.is_list_item() || prev.span.end + 1 != start {
                return EditResult::NONE;
            }
            let col = prev.content.start - prev.span.start;
            if col <= indent {
                return EditResult::NONE;
            }
            col
        } else {
            let mut target = 0usize;
            for p in self.blocks[..idx].iter().rev() {
                match p.kind {
                    BlockKind::ListItem { indent: pi, .. } if pi < indent => {
                        target = pi;
                        break;
                    }
                    BlockKind::ListItem { .. } | BlockKind::Blank => {}
                    _ => break,
                }
            }
            target
        };
        self.apply(start, start + indent, &" ".repeat(target), None);
        self.focus_at(start + target)
    }

    // -----------------------------------------------------------------------
    // 格式命令
    // -----------------------------------------------------------------------

    /// 给选区加/去掉行内标记（`**`、`*`、`~~`、`` ` ``）。没有选区时插入一对标记并把光标放在中间。
    pub fn wrap_selection(&mut self, id: BlockId, sel: Option<Range<usize>>, marker: &str) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        if !b.is_editable() {
            return EditResult::NONE;
        }
        let cur = b.extract(&self.text).to_string();
        let n = cur.chars().count();
        let (s, e) = match sel {
            Some(r) if r.start < r.end => (r.start.min(n), r.end.min(n)),
            Some(r) => (r.start.min(n), r.start.min(n)),
            None => (n, n),
        };
        let (sb, eb) = (char_to_byte(&cur, s), char_to_byte(&cur, e));
        let (before, selected, after) = (&cur[..sb], &cur[sb..eb], &cur[eb..]);
        let m = marker.chars().count();
        let (out, cursor) = if s == e {
            (format!("{before}{marker}{marker}{after}"), s + m)
        } else if before.ends_with(marker) && after.starts_with(marker) {
            (format!("{}{selected}{}", &before[..before.len() - marker.len()], &after[marker.len()..]), s.saturating_sub(m))
        } else {
            (format!("{before}{marker}{selected}{marker}{after}"), e + 2 * m)
        };
        self.rewrite(&b, &out, cursor)
    }

    fn convert(&mut self, b: &Block, to: BlockKind, cursor: usize) -> EditResult {
        let cur = b.extract(&self.text).to_string();
        let rendered = to.render_content(&cur);
        // 光标是"可编辑内容"里的字符下标，与块前缀无关，不随前缀长度变化
        let cursor = cursor.min(cur.chars().count());
        let inner = char_to_byte(&cur, cursor);
        let pos = b.span.start
            + match &to {
                BlockKind::Quote => block::quote_byte_pos(&rendered, &cur, inner),
                _ => to.prefix_len() + inner,
            };
        self.apply(b.span.start, b.span.end, &rendered, None);
        self.focus_at(pos)
    }

    /// 设为 N 级标题；`level == 0` 或与当前级别相同时变回段落。
    pub fn set_heading(&mut self, id: BlockId, level: u8, cursor: usize) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        let level = level.min(6);
        if level == 0 || b.heading_level() == Some(level) {
            if matches!(b.kind, BlockKind::Paragraph | BlockKind::Blank) {
                return EditResult::NONE;
            }
            return self.convert(&b, BlockKind::Paragraph, cursor);
        }
        self.convert(&b, BlockKind::Heading { level }, cursor)
    }

    /// 设为（无序/有序）列表；如果已经是这种列表则变回段落。
    pub fn toggle_list(&mut self, id: BlockId, ordered: bool, cursor: usize) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        let same = match b.kind {
            BlockKind::ListItem { marker: ListMarker::Bullet(_), .. } => !ordered,
            BlockKind::ListItem { marker: ListMarker::Number { .. }, .. } => ordered,
            _ => false,
        };
        if same {
            let keep_indent = match b.kind {
                BlockKind::ListItem { indent, .. } => indent,
                _ => 0,
            };
            let _ = keep_indent;
            return self.convert(&b, BlockKind::Paragraph, cursor);
        }
        let marker = if ordered { ListMarker::Number { start: 1, delim: '.' } } else { ListMarker::Bullet('-') };
        self.convert(&b, BlockKind::ListItem { indent: 0, marker, task: None }, cursor)
    }

    /// 设为引用；已是引用则变回段落。
    pub fn toggle_quote(&mut self, id: BlockId, cursor: usize) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        if matches!(b.kind, BlockKind::Quote) {
            return self.convert(&b, BlockKind::Paragraph, cursor);
        }
        self.convert(&b, BlockKind::Quote, cursor)
    }

    /// 列表项 <-> 任务列表项。
    pub fn toggle_task(&mut self, id: BlockId, cursor: usize) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        let BlockKind::ListItem { indent, marker, task } = b.kind else {
            return EditResult::NONE;
        };
        let to = BlockKind::ListItem { indent, marker, task: if task.is_some() { None } else { Some(false) } };
        self.convert(&b, to, cursor)
    }

    /// 勾选/取消任务列表项。
    pub fn toggle_checkbox(&mut self, id: BlockId) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        let BlockKind::ListItem { task: Some(_), .. } = b.kind else {
            return EditResult::NONE;
        };
        let c = &self.text[b.content.clone()];
        let on = c.as_bytes()[1] != b' ';
        let replacement = if on { "[ ]" } else { "[x]" };
        self.apply(b.content.start, b.content.start + 3, replacement, None);
        EditResult { changed: true, focus: None }
    }

    // -----------------------------------------------------------------------
    // 插入
    // -----------------------------------------------------------------------

    /// 在光标处插入文本（图片引用、链接等）。
    pub fn insert_text(&mut self, id: BlockId, cursor: usize, text: &str) -> EditResult {
        let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
        if !b.is_editable() {
            return EditResult::NONE;
        }
        let cur = b.extract(&self.text).to_string();
        let c = cursor.min(cur.chars().count());
        let text = if b.is_single_line() { text.replace('\n', " ") } else { text.to_string() };
        let at = char_to_byte(&cur, c);
        let out = format!("{}{text}{}", &cur[..at], &cur[at..]);
        self.rewrite(&b, &out, c + text.chars().count())
    }

    /// 用给定文本替换当前块的选区（没有选区时在光标处插入）。用于替换式命令。
    pub fn replace_selection(&mut self, id: BlockId, sel: Option<Range<usize>>, text: &str) -> EditResult {
        match sel {
            Some(r) if r.start < r.end => {
                let Some(b) = self.block(id).cloned() else { return EditResult::NONE };
                let cur = b.extract(&self.text).to_string();
                let n = cur.chars().count();
                let (s, e) = (r.start.min(n), r.end.min(n));
                let (sb, eb) = (char_to_byte(&cur, s), char_to_byte(&cur, e));
                let out = format!("{}{text}{}", &cur[..sb], &cur[eb..]);
                self.rewrite(&b, &out, s + text.chars().count())
            }
            _ => self.insert_text(id, sel.map_or(usize::MAX, |r| r.start), text),
        }
    }

    /// 在块之后插入新的块文本（前后保证空行分隔），光标落在块文本内 `cursor_into` 字节处。
    pub fn insert_block_after(&mut self, id: BlockId, block_text: &str, cursor_into: usize) -> EditResult {
        let Some(idx) = self.block_index(id) else { return EditResult::NONE };
        let b = self.blocks[idx].clone();
        // 前后都保证空行分隔；当前块或下一块已经是空行时不必再补
        let next_blank = self.blocks.get(idx + 1).is_some_and(Block::is_blank);
        let head = if b.is_blank() { "\n" } else { "\n\n" };
        let tail = if next_blank { "" } else { "\n\n" };
        let at = b.span.end;
        self.apply(at, at, &format!("{head}{block_text}{tail}"), None);
        self.focus_at(at + head.len() + cursor_into)
    }

    pub fn insert_code_block(&mut self, id: BlockId, lang: &str) -> EditResult {
        let head = format!("```{lang}\n");
        let text = format!("{head}```");
        self.insert_block_after(id, &text, head.len())
    }

    pub fn insert_math_block(&mut self, id: BlockId) -> EditResult {
        self.insert_block_after(id, "$$\n$$", 3)
    }

    pub fn insert_table(&mut self, id: BlockId, rows: usize, cols: usize) -> EditResult {
        let (rows, cols) = (rows.clamp(1, 24), cols.clamp(1, 12));
        let mut s = String::from("|");
        for c in 1..=cols {
            s.push_str(&format!(" 列{c} |"));
        }
        s.push_str("\n|");
        for _ in 0..cols {
            s.push_str(" --- |");
        }
        for _ in 0..rows {
            s.push_str("\n|");
            for _ in 0..cols {
                s.push_str("     |");
            }
        }
        self.insert_block_after(id, &s, 2)
    }

    pub fn insert_hr(&mut self, id: BlockId) -> EditResult {
        self.insert_block_after(id, "---", 4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_with(doc: &Document, text: &str) -> Block {
        doc.blocks.iter().find(|b| &doc.text[b.span.clone()] == text).expect("block").clone()
    }

    /// 以"回车"提交新文本，返回聚焦块的可编辑文本与光标位置
    fn commit(doc: &mut Document, id: BlockId, new: &str, cursor: usize, enter: bool) -> (String, usize, BlockKind) {
        let r = doc.commit_block(id, new, Some(cursor), enter, false);
        let (fid, c) = r.focus.expect("focus");
        let b = doc.block(fid).expect("focused block exists").clone();
        (b.extract(&doc.text).to_string(), c, b.kind)
    }

    #[test]
    fn space_in_a_blank_line_keeps_the_focus_on_that_line() {
        // 空行块的范围是零宽的：敲一个空格后光标位置落在块范围之外，
        // 焦点曾经因此整个丢掉（文档末尾）或跳进下一段（文档中间）
        let mut doc = Document::from_text("第一段\n\n".to_owned(), None);
        let blank = doc.blocks.last().unwrap().id;
        let r = doc.commit_block(blank, " ", Some(1), false, false);
        assert!(r.changed);
        let (fid, _) = r.focus.expect("文档末尾的空行上敲空格不该丢焦点");
        assert_eq!(fid, blank, "焦点应该还在这个空行块上");
        assert!(doc.block(fid).is_some());
        assert_eq!(doc.text, "第一段\n\n ");

        let mut doc = Document::from_text("第一段\n\n第二段".to_owned(), None);
        let blank = doc.blocks.iter().find(|b| matches!(b.kind, BlockKind::Blank)).unwrap().id;
        let r = doc.commit_block(blank, " ", Some(1), false, false);
        assert!(r.changed);
        let (fid, _) = r.focus.expect("文档中间的空行上敲空格不该丢焦点");
        // 光标不再留在原来那块（结构变了），但必须落在敲了空格的那一行上，而不是跳进第二段
        let fb = doc.block(fid).expect("焦点块应该存在");
        assert!(matches!(fb.kind, BlockKind::Blank), "焦点应该还在空行上：{:?}", fb.kind);
        assert_eq!(fb.span.start, 11, "焦点应该落在敲了空格的那一行上");
        assert_eq!(doc.text, "第一段\n\n \n\n第二段");
    }

    #[test]
    fn byte_at_the_end_of_the_text_maps_to_the_last_block() {
        let doc = Document::from_text("第一段\n\n".to_owned(), None);
        let n = doc.text.len();
        let i = doc.block_at_byte(n).expect("文末的字节位置应该能落到块上");
        assert!(matches!(doc.blocks[i].kind, BlockKind::Blank), "文末应该落到空行块上");
        assert_eq!(doc.block_at_byte(0), Some(0), "文首的字节位置落在第一块上");
    }    #[test]
    fn enter_at_end_of_paragraph_creates_blank_line() {
        let mut doc = Document::from_text("abc".into(), None);
        let id = block_with(&doc, "abc").id;
        let (text, c, kind) = commit(&mut doc, id, "abc\n", 4, true);
        assert_eq!(doc.text, "abc\n");
        assert_eq!(text, "");
        assert_eq!(c, 0);
        assert!(matches!(kind, BlockKind::Blank));
    }

    #[test]
    fn typing_on_the_new_blank_line_starts_a_paragraph() {
        // 段末回车后在新行里打字：是新的一段，不是上一段的软换行
        let mut doc = Document::from_text("abc".into(), None);
        let id = block_with(&doc, "abc").id;
        commit(&mut doc, id, "abc\n", 4, true);
        let blank = doc.blocks.iter().find(|b| b.is_blank()).unwrap().id;
        let r = doc.commit_block(blank, "def", Some(3), false, false);
        assert_eq!(doc.text, "abc\n\ndef");
        // 块的 id 不变，编辑器不用换焦点
        let (fid, c) = r.focus.unwrap();
        assert_eq!(fid, blank);
        assert_eq!(c, 3);
        assert!(matches!(doc.block(fid).unwrap().kind, BlockKind::Paragraph));
    }

    #[test]
    fn typing_between_paragraphs_adds_a_paragraph() {
        let mut doc = Document::from_text("abc\n\ndef".into(), None);
        let blank = doc.blocks.iter().find(|b| b.is_blank()).unwrap().id;
        let r = doc.commit_block(blank, "x", Some(1), false, false);
        assert_eq!(doc.text, "abc\n\nx\n\ndef");
        assert_eq!(r.focus.unwrap(), (blank, 1));
    }

    #[test]
    fn enter_on_a_blank_line_after_a_list_item() {
        // 列表项下面的空行里打字再回车：新段落和列表隔开，光标落在段落下面
        let mut doc = Document::from_text("- a\n".into(), None);
        let blank = doc.blocks.iter().find(|b| b.is_blank()).unwrap().id;
        doc.commit_block(blank, "x\n", Some(2), true, false);
        assert_eq!(doc.text, "- a\n\nx\n");
    }
    #[test]
    fn commit_source_replaces_whole_block() {
        let mut doc = Document::from_text("前文\n\n```rust\nfn main() {}\n```\n\n后文".to_owned(), None);
        let code = doc.blocks.iter().find(|b| matches!(b.kind, BlockKind::CodeBlock { .. })).unwrap().clone();
        let r = doc.commit_source(code.id, "```python\nfn main() {}\n```", 9);
        assert!(r.changed);
        let (fid, _) = r.focus.expect("应聚焦在代码块上");
        assert_eq!(fid, code.id);
        let after = doc.block(fid).unwrap();
        assert!(matches!(&after.kind, BlockKind::CodeBlock { lang, closed: true, .. } if lang == "python"));
        assert_eq!(doc.text, "前文\n\n```python\nfn main() {}\n```\n\n后文");
        // 内容没变
        assert_eq!(doc.commit_source(fid, "```python\nfn main() {}\n```", 0), EditResult::NONE);
        // 删掉围栏：变成普通段落，焦点还落在同一块
        let r = doc.commit_source(fid, "fn main() {}", 3);
        let (fid, cursor) = r.focus.expect("应聚焦");
        assert_eq!(fid, code.id);
        assert_eq!(doc.block(fid).unwrap().kind, BlockKind::Paragraph);
        assert_eq!(cursor, 3);
    }

    #[test]
    fn enter_in_middle_splits_into_two_paragraphs() {
        let mut doc = Document::from_text("abcdef".into(), None);
        let id = block_with(&doc, "abcdef").id;
        let (text, c, _) = commit(&mut doc, id, "abc\ndef", 4, true);
        assert_eq!(doc.text, "abc\n\ndef");
        assert_eq!(text, "def");
        assert_eq!(c, 0);
    }

    #[test]
    fn enter_at_start_keeps_cursor_on_new_empty_line() {
        let mut doc = Document::from_text("abcdef".into(), None);
        let id = block_with(&doc, "abcdef").id;
        let (text, c, _) = commit(&mut doc, id, "\nabcdef", 1, true);
        assert_eq!(doc.text, "\n\nabcdef");
        assert_eq!(text, "");
        assert_eq!(c, 0);
    }

    #[test]
    fn shift_enter_keeps_soft_break() {
        let mut doc = Document::from_text("abcdef".into(), None);
        let id = block_with(&doc, "abcdef").id;
        let r = doc.commit_block(id, "abc\ndef", Some(4), true, true);
        assert_eq!(doc.text, "abc\ndef");
        assert_eq!(r.focus, Some((id, 4)));
    }

    #[test]
    fn list_enter_creates_next_item_and_renumbers() {
        let mut doc = Document::from_text("1. a\n2. b".into(), None);
        let id = block_with(&doc, "1. a").id;
        let (text, c, _) = commit(&mut doc, id, "a\n", 2, true);
        assert_eq!(doc.text, "1. a\n2. \n3. b");
        assert_eq!(text, "");
        assert_eq!(c, 0);
    }

    #[test]
    fn empty_list_item_enter_exits_list() {
        let mut doc = Document::from_text("- a\n- ".into(), None);
        let id = block_with(&doc, "- ").id;
        let (text, c, kind) = commit(&mut doc, id, "\n", 1, true);
        assert_eq!(doc.text, "- a\n");
        assert_eq!(text, "");
        assert_eq!(c, 0);
        assert!(matches!(kind, BlockKind::Blank));
    }

    #[test]
    fn list_enter_in_middle_splits_item() {
        let mut doc = Document::from_text("- abcd".into(), None);
        let id = block_with(&doc, "- abcd").id;
        let (text, c, _) = commit(&mut doc, id, "ab\ncd", 3, true);
        assert_eq!(doc.text, "- ab\n- cd");
        assert_eq!(text, "cd");
        assert_eq!(c, 0);
    }

    #[test]
    fn quote_enter_adds_line_then_exits() {
        let mut doc = Document::from_text("> a".into(), None);
        let id = doc.blocks[0].id;
        let (text, c, kind) = commit(&mut doc, id, "a\n", 2, true);
        assert_eq!(doc.text, "> a\n>");
        assert!(matches!(kind, BlockKind::Quote));
        assert_eq!(text, "a\n");
        assert_eq!(c, 2);

        let quote = doc.blocks[0].id;
        let (text, c, kind) = commit(&mut doc, quote, "a\n\n", 3, true);
        assert_eq!(doc.text, "> a\n>\n");
        assert!(matches!(kind, BlockKind::Blank));
        assert_eq!(text, "");
        assert_eq!(c, 0);
    }

    #[test]
    fn backspace_at_start_removes_blank_line_above() {
        let mut doc = Document::from_text("abc\n\ndef".into(), None);
        let id = block_with(&doc, "def").id;
        let r = doc.backspace_at_start(id);
        assert_eq!(doc.text, "abc\ndef");
        let (fid, c) = r.focus.unwrap();
        assert_eq!(doc.block(fid).unwrap().extract(&doc.text), "abc\ndef");
        assert_eq!(c, 4);
    }

    #[test]
    fn backspace_at_start_merges_into_list_item() {
        let mut doc = Document::from_text("- a\n- b".into(), None);
        let id = block_with(&doc, "- b").id;
        let r = doc.backspace_at_start(id);
        assert_eq!(doc.text, "- ab");
        let (fid, c) = r.focus.unwrap();
        assert_eq!(doc.block(fid).unwrap().extract(&doc.text), "ab");
        assert_eq!(c, 1);
    }

    #[test]
    fn backspace_on_empty_heading_demotes_to_paragraph() {
        let mut doc = Document::from_text("# ".into(), None);
        let id = doc.blocks[0].id;
        let r = doc.backspace_at_start(id);
        assert_eq!(doc.text, "");
        assert!(doc.block(r.focus.unwrap().0).unwrap().is_blank());
    }

    #[test]
    fn typing_fence_creates_closed_code_block() {
        let mut doc = Document::from_text("".into(), None);
        let id = doc.blocks[0].id;
        let (text, c, kind) = commit(&mut doc, id, "```", 3, false);
        assert_eq!(doc.text, "```\n```");
        assert!(matches!(kind, BlockKind::CodeBlock { closed: true, .. }));
        assert_eq!(text, "");
        assert_eq!(c, 0);
    }

    #[test]
    fn heading_enter_creates_paragraph_below() {
        let mut doc = Document::from_text("# h\nnext".into(), None);
        let id = block_with(&doc, "# h").id;
        let r = doc.enter_after_block(id);
        assert_eq!(doc.text, "# h\n\nnext");
        let (fid, c) = r.focus.unwrap();
        assert!(doc.block(fid).unwrap().is_blank());
        assert_eq!(c, 0);
    }

    #[test]
    fn convert_keeps_cursor_in_middle() {
        let mut doc = Document::from_text("abcdef\n".into(), None);
        let id = block_with(&doc, "abcdef").id;
        let r = doc.set_heading(id, 3, 3);
        assert_eq!(doc.text, "### abcdef\n");
        assert_eq!(r.focus, Some((id, 3)));
        let r = doc.toggle_quote(id, 3);
        assert_eq!(doc.text, "> abcdef\n");
        assert_eq!(r.focus, Some((id, 3)));
        let r = doc.toggle_list(id, true, 3);
        assert_eq!(doc.text, "1. abcdef\n");
        assert_eq!(r.focus, Some((id, 3)));
        let r = doc.set_heading(id, 0, 3);
        assert_eq!(doc.text, "abcdef\n");
        assert_eq!(r.focus, Some((id, 3)));
    }

    #[test]
    fn format_commands() {
        let mut doc = Document::from_text("abc\n".into(), None);
        let id = block_with(&doc, "abc").id;

        let r = doc.wrap_selection(id, None, "**");
        assert_eq!(doc.text, "abc****\n");
        assert_eq!(r.focus, Some((id, 5)));

        // 选区加粗：从干净的文档重新开始
        let mut doc = Document::from_text("abc\n".into(), None);
        let id = block_with(&doc, "abc").id;
        let r = doc.wrap_selection(id, Some(0..3), "**");
        assert_eq!(doc.text, "**abc**\n");
        assert_eq!(r.focus, Some((id, 7)));

        let r = doc.set_heading(id, 2, 7);
        assert_eq!(doc.text, "## **abc**\n");
        assert_eq!(r.focus, Some((id, 7))); // 光标是块内内容下标，不含 `## ` 前缀

        // 标题 → 引用：按"内容"转换，标题标记不保留（与 Typora 一致）
        doc.toggle_quote(id, 7);
        assert_eq!(doc.text, "> **abc**\n");
        doc.toggle_quote(id, 7);
        assert_eq!(doc.text, "**abc**\n");

        doc.toggle_list(id, false, 7);
        assert_eq!(doc.text, "- **abc**\n");
        doc.toggle_task(id, 7);
        assert_eq!(doc.text, "- [ ] **abc**\n");
        doc.toggle_checkbox(id);
        assert_eq!(doc.text, "- [x] **abc**\n");
    }

    #[test]
    fn indent_list_item() {
        let mut doc = Document::from_text("- a\n- b".into(), None);
        let b = block_with(&doc, "- b").id;
        let r = doc.indent_item(b, true);
        assert_eq!(doc.text, "- a\n  - b");
        assert!(doc.block(r.focus.unwrap().0).unwrap().extract(&doc.text) == "b");
        let r = doc.indent_item(r.focus.unwrap().0, false);
        assert_eq!(doc.text, "- a\n- b");
        let _ = r;
    }

    #[test]
    fn insert_commands() {
        let mut doc = Document::from_text("abc".into(), None);
        let id = block_with(&doc, "abc").id;
        let r = doc.insert_code_block(id, "rust");
        assert_eq!(doc.text, "abc\n\n```rust\n```\n\n");
        let (cid, c) = r.focus.unwrap();
        assert!(matches!(doc.block(cid).unwrap().kind, BlockKind::CodeBlock { .. }));
        assert_eq!(c, 0);

        doc.insert_table(id, 2, 2);
        assert_eq!(
            doc.text,
            "abc\n\n| 列1 | 列2 |\n| --- | --- |\n|     |     |\n|     |     |\n\n```rust\n```\n\n"
        );
    }

    #[test]
    fn ids_stay_stable_while_typing() {
        let mut doc = Document::from_text("a\n\nb\n".into(), None);
        let ids: Vec<BlockId> = doc.blocks.iter().map(|b| b.id).collect();
        let first = ids[0];
        doc.commit_block(first, "ax", Some(2), false, false);
        let ids2: Vec<BlockId> = doc.blocks.iter().map(|b| b.id).collect();
        assert_eq!(ids, ids2);
        assert_eq!(doc.text, "ax\n\nb\n");
    }

    #[test]
    fn write_to_replaces_atomically_and_keeps_the_old_file_on_bad_input() {
        let dir = std::env::temp_dir().join(format!("rumd-write-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.md");
        Document::write_to("first\n", &path, false).unwrap();
        let t1 = std::fs::metadata(&path).unwrap().modified().unwrap();
        Document::write_to("second\n", &path, true).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second\r\n");
        assert!(std::fs::metadata(&path).unwrap().modified().unwrap() >= t1);
        // 临时文件不留下来
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 1, "{left:?}");
        // 目标是目录时写不进去，原内容不受影响
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(blocked.join("keep")).unwrap();
        assert!(Document::write_to("x", &blocked, false).is_err());
        assert!(blocked.join("keep").is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_saved_only_clears_dirty_when_nothing_changed_since() {
        let dir = std::env::temp_dir().join(format!("rumd-mark-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.md");
        let mut doc = Document::from_text("a".to_owned(), Some(path.clone()));
        let version = doc.version;
        doc.dirty = true;
        let mtime = Document::write_to(&doc.text, &path, false).unwrap();
        // 期间又改了一个字：不算保存成功
        doc.set_text("ab".to_owned());
        assert!(!doc.mark_saved(version, mtime));
        assert!(doc.is_dirty());
        // 按最新的内容再保存一次
        let version = doc.version;
        doc.dirty = true;
        let mtime = Document::write_to(&doc.text, &path, false).unwrap();
        assert!(doc.mark_saved(version, mtime));
        assert!(!doc.is_dirty());
        assert!(!doc.changed_on_disk());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn random_edits_keep_spans_on_char_boundaries() {
        // 照着“打字”的样子随机编辑：在随机块的随机字符位置插入 ASCII / 汉字 / 换行 / 各种标记。
        // 每一步都要求所有块的 span、content 落在字符边界上——否则后面切片就会崩。
        let mut doc = Document::from_text(include_str!("sample.md").to_owned(), None);
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let alphabet = ['a', 'B', ' ', '\n', '中', '文', '`', '"', '#', '-', '>', '|', '*', '9'];
        for step in 0..3000 {
            let bi = (next() as usize) % doc.blocks.len();
            let block = doc.blocks[bi].clone();
            let text = if matches!(
                block.kind,
                BlockKind::CodeBlock { fence: Some(_), .. } | BlockKind::MathBlock { .. } | BlockKind::FrontMatter
            ) {
                doc.text[block.span.clone()].to_owned()
            } else {
                block.extract(&doc.text).into_owned()
            };
            let chars: Vec<char> = text.chars().collect();
            let at = (next() as usize) % (chars.len() + 1);
            let ch = alphabet[(next() as usize) % alphabet.len()];
            let mut new: String = chars[..at].iter().collect();
            new.push(ch);
            new.extend(chars[at..].iter());
            let res = doc.commit_block(block.id, &new, Some(at + 1), ch == '\n', false);
            if let Some((fid, cursor)) = res.focus {
                let len = doc.block(fid).map(|b| b.extract(&doc.text).chars().count()).unwrap_or(0);
                assert!(cursor <= len, "step {step}: cursor {cursor} > {len}");
            }
            for b in &doc.blocks {
                assert!(
                    doc.text.is_char_boundary(b.span.start) && doc.text.is_char_boundary(b.span.end),
                    "step {step}: {:?} span {:?} 不在字符边界上（正文 {} 字节）",
                    b.kind,
                    b.span,
                    doc.text.len()
                );
                assert!(b.span.end <= doc.text.len(), "step {step}: span 超出正文末尾");
                assert!(
                    b.content.start <= b.content.end
                        && b.content.end <= doc.text.len()
                        && doc.text.is_char_boundary(b.content.start)
                        && doc.text.is_char_boundary(b.content.end),
                    "step {step}: {:?} content {:?} 不合法",
                    b.kind,
                    b.content
                );
            }
        }
    }
}
