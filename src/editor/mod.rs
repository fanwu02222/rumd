//! 所见即所得的块编辑器。
//!
//! 全文是唯一的数据源：每个块要么是只读的富文本（见 [`view`]），要么（获得焦点的那个）是一个
//! `TextEdit`。这里负责按键、焦点与光标在块之间的移动、把编辑框里的文字提交回 [`Document`]、
//! 整篇文档的撤销重做，以及右键菜单。

pub mod source;
pub mod view;

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{
    Align, Context, CornerRadius, CursorIcon, Event, EventFilter, FontId, Frame, Galley, Id, Key, KeyboardShortcut,
    ImeEvent, Layout, Modifiers, Rect, Sense, Shape, TextBuffer, TextEdit, TextFormat, Ui, UiBuilder, Vec2,
    ViewportCommand,
    pos2, vec2,
};

use crate::block::{Block, BlockId, BlockKind};
use crate::code_highlight::{self, Kind};
use crate::document::{Document, EditResult};
use crate::images::{self, ImageStore};
use crate::inline;
use crate::search::Search;
use crate::textutil;
use crate::theme::{EditorPalette, Typography};

use view::{BlockLayout, Look};

/// 连续输入合并成一步撤销的最长间隔（秒）。
const MERGE_SECS: f64 = 1.0;
/// 一串连续输入总共改动超过这么多字节就另起一步撤销。
const MERGE_BYTES: usize = 64;
/// 最多保留的撤销步数。
const HISTORY_LIMIT: usize = 200;
/// 翻页时一次跨过的行数。
const PAGE_ROWS: usize = 12;

/// 编辑器自己处理不了、要交给应用去做的事。
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    OpenUrl(String),
    OpenFile(PathBuf),
    /// 用户选择了“插入图片”：应用弹出文件选择框后调用 [`Editor::insert_image`]。
    PickImage,
    Notify(String),
}

/// 可以从菜单或快捷键触发的编辑命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Bold,
    Italic,
    Code,
    Strike,
    Link,
    /// 0 = 正文
    Heading(u8),
    Quote,
    BulletList,
    OrderedList,
    TaskList,
    CodeBlock,
    Math,
    Table,
    Rule,
    Undo,
    Redo,
}

/// 画一帧编辑器需要的外部参数。
pub struct EditorEnv<'a> {
    pub palette: &'a EditorPalette,
    pub typography: &'a Typography,
    pub images: &'a mut ImageStore,
    pub search: &'a Search,
    pub source_mode: bool,
    /// 文档所在目录（解析相对路径的图片）
    pub dir: Option<&'a Path>,
    /// 粘贴图片时生成的文件名前缀
    pub stamp: &'a str,
    /// 存放粘贴 / 拖入图片的目录名
    pub image_dir_name: &'a str,
    /// 正文栏的最大宽度；None 表示占满。
    pub max_width: Option<f32>,
}

/// 这次编辑是怎么来的。决定能不能和上一步合并成一次撤销：
/// 连续输入的文字合并成一串，连续删除合并成一串，其它（命令、回车、粘贴）各算一步。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Type,
    Delete,
    Other,
}
/// 一次改动之前的文档状态。
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub text: String,
    /// 当时聚焦的块和光标（该块编辑文本里的字符下标）
    pub block: Option<(BlockId, usize)>,
    /// 光标在全文中的字节位置（块 id 失效时用它重新定位）
    pub byte: usize,
}

/// 整篇文档的撤销 / 重做历史。
#[derive(Default)]
pub struct History {
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// 正在合并的一串输入：(块, 上一次输入的时刻, 输入种类)
    burst: Option<(BlockId, f64, EditKind)>,
}

impl History {
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.burst = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// 紧接着的一次编辑能不能并入正在进行的一串输入：同一种输入、同一个块、间隔够短、
    /// 这一串改动总量不大。
    pub fn continues(&self, block: Option<BlockId>, now: f64, len_before: usize, kind: EditKind) -> bool {
        let Some((b, t, k)) = self.burst else { return false };
        if block != Some(b) || k != kind || now - t >= MERGE_SECS {
            return false;
        }
        self.undo.last().is_some_and(|snap| snap.text.len().abs_diff(len_before) <= MERGE_BYTES)
    }

    /// 记录一次改动之前的状态，并开始新的一串输入。
    pub fn push(&mut self, snap: Snapshot, block: Option<BlockId>, now: f64, kind: EditKind) {
        self.push_break(snap);
        self.burst = if kind == EditKind::Other { None } else { block.map(|b| (b, now, kind)) };
    }

    /// 记录一次改动之前的状态，并且之后不再和别的输入合并（命令、回车都是这样）。
    pub fn push_break(&mut self, snap: Snapshot) {
        self.push_keep_redo(snap);
        self.redo.clear();
    }

    /// 重做时用：把当前状态记到撤销栈，但保留剩下的重做步骤。
    pub fn push_keep_redo(&mut self, snap: Snapshot) {
        self.undo.push(snap);
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.burst = None;
    }

    /// 一次改动并入了现有的输入串：只刷新时间。
    pub fn touch(&mut self, now: f64) {
        self.burst = self.burst.map(|(b, _, k)| (b, now, k));
    }

    pub fn pop_undo(&mut self) -> Option<Snapshot> {
        self.burst = None;
        self.undo.pop()
    }

    pub fn push_redo(&mut self, snap: Snapshot) {
        self.redo.push(snap);
    }

    pub fn pop_redo(&mut self) -> Option<Snapshot> {
        self.burst = None;
        self.redo.pop()
    }
}
/// 上一帧某个块的文字几何信息，光标跨块移动时用。下标都是该块**编辑文本**里的字符下标。
#[derive(Clone)]
enum GeomText {
    /// 只读块：排版结果 + 正文在完整源码里的偏移
    Readonly(Arc<BlockLayout>, usize),
    /// 聚焦块：编辑框排出来的 galley
    Edit { galley: Arc<Galley>, pos: Vec2 },
}

/// 上一帧某个块在屏幕上的位置和文字布局。
#[derive(Clone)]
struct Geom {
    rect: Rect,
    text: GeomText,
}

impl Geom {
    fn len(&self) -> usize {
        match &self.text {
            GeomText::Readonly(layout, off) => layout.source_len() + off,
            GeomText::Edit { galley, .. } => galley.job.text.chars().count(),
        }
    }

    fn rows(&self) -> usize {
        match &self.text {
            GeomText::Readonly(layout, _) => layout.rows(),
            GeomText::Edit { galley, .. } => galley.rows.len(),
        }
    }

    /// 第 `index` 个字符前的插入符矩形（屏幕坐标）。
    fn caret_rect(&self, index: usize) -> Option<Rect> {
        match &self.text {
            GeomText::Readonly(layout, off) => {
                layout.caret_rect(index.saturating_sub(*off)).map(|r| r.translate(self.rect.min.to_vec2()))
            }
            GeomText::Edit { galley, pos } => Some(
                galley
                    .pos_from_cursor(CCursor::new(index.min(self.len())))
                    .translate(self.rect.min.to_vec2() + *pos),
            ),
        }
    }

    /// 第 `index` 个字符所在行的行号。
    fn row_of(&self, index: usize) -> Option<usize> {
        match &self.text {
            GeomText::Readonly(layout, off) => layout.row_of(index.saturating_sub(*off)),
            GeomText::Edit { galley, .. } => Some(galley.layout_from_cursor(CCursor::new(index.min(self.len()))).row),
        }
    }

    /// 第 `row` 行上、块内横坐标为 `x` 的位置对应的字符下标。
    fn index_at_row(&self, x: f32, row: usize) -> Option<usize> {
        match &self.text {
            GeomText::Readonly(layout, off) => layout.index_at_row(x, row).map(|i| i + off),
            GeomText::Edit { galley, pos } => {
                let row = galley.rows.get(row)?;
                let y = (row.min_y() + row.max_y()) / 2.0;
                Some(galley.cursor_from_pos(vec2(x - pos.x, y)).index.0.min(self.len()))
            }
        }
    }
}

/// 第 `idx` 个字符的字节位置；超出末尾时取末尾。
fn char_to_byte(text: &str, idx: usize) -> usize {
    text.char_indices().map(|(i, _)| i).nth(idx).unwrap_or(text.len())
}

/// 把字节位置夹到字符边界上（最多退到字符开头）。
fn clamp_down(text: &str, mut byte: usize) -> usize {
    byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// 按字节范围取一段文本，范围越界或落在字符中间都夹到合法位置。
/// 同一帧里正文可能已经被改过，块上记的范围就旧了，不能直接切。
fn span_slice<'a>(text: &'a str, span: &std::ops::Range<usize>) -> &'a str {
    let start = clamp_down(text, span.start);
    let end = clamp_down(text, span.end).max(start);
    &text[start..end]
}

/// 聚焦时编辑框里显示的文字：普通块是去掉结构标记的正文，整块源码类是完整源码。
fn edit_text<'a>(doc: &'a Document, block: &Block) -> Cow<'a, str> {
    if full_source(&block.kind) {
        Cow::Borrowed(span_slice(&doc.text, &block.span))
    } else {
        block.extract(&doc.text)
    }
}

fn edit_len(doc: &Document, block: &Block) -> usize {
    edit_text(doc, block).chars().count()
}

/// 聚焦时显示并编辑完整源码的块。
fn full_source(kind: &BlockKind) -> bool {
    matches!(kind, BlockKind::CodeBlock { fence: Some(_), .. } | BlockKind::MathBlock { .. } | BlockKind::FrontMatter)
}

/// 编辑态用代码样式显示的块。
fn code_like(kind: &BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::CodeBlock { .. }
            | BlockKind::MathBlock { .. }
            | BlockKind::FrontMatter
            | BlockKind::Table
            | BlockKind::HtmlBlock
    )
}

/// 完整源码里正文从第几个字符开始（[`Block::extract`] 的结果相对源码开头的偏移）。
fn full_offset(block: &Block, text: &str) -> usize {
    if !full_source(&block.kind) || block.content.start < block.span.start || block.content.start > text.len() {
        return 0;
    }
    span_slice(text, &(block.span.start..block.content.start)).chars().count()
}

/// 编辑文本里的字符下标 -> 全文字节位置。
fn byte_of(doc: &Document, block: &Block, edit_idx: usize) -> usize {
    if full_source(&block.kind) {
        let start = clamp_down(&doc.text, block.span.start);
        let src = span_slice(&doc.text, &block.span);
        return start + char_to_byte(src, edit_idx);
    }
    let extracted = block.extract(&doc.text);
    block.byte_pos(&doc.text, &extracted, edit_idx.min(extracted.chars().count()))
}

/// 正文（[`Block::extract`] 的结果）里的字符下标 -> 编辑文本里的字符下标。
fn edit_index(doc: &Document, block: &Block, content: usize) -> usize {
    (content + full_offset(block, &doc.text)).min(edit_len(doc, block))
}

fn hash_text(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// 聚焦块的编辑框用的排版。
fn edit_job(kind: &BlockKind, text: &str, wrap_width: f32, look: &Look<'_>) -> LayoutJob {
    let (palette, typography, metrics) = (look.palette, look.typography, look.metrics);
    match kind {
        BlockKind::Blank => {
            let mut job = inline::render_source("", &view::body_style(look, wrap_width), palette);
            job.first_row_min_height = metrics.blank;
            job
        }
        BlockKind::Heading { level } => inline::render_source(text, &view::heading_style(look, *level, wrap_width), palette),
        BlockKind::CodeBlock { fence: Some(_), lang, .. } => {
            fenced_job(text, lang, typography.code_font(), metrics.code_line, palette, wrap_width)
        }
        k if code_like(k) => code_highlight::code_job(
            text,
            if matches!(k, BlockKind::HtmlBlock) { "html" } else { "" },
            typography.code_font(),
            metrics.code_line,
            palette,
            wrap_width,
        ),
        _ => inline::render_source(text, &view::body_style(look, wrap_width), palette),
    }
}

/// 围栏行（```、~~~、$$、---）。
fn is_fence_line(line: &str) -> bool {
    let t = line.trim();
    match t.chars().next() {
        Some(c @ ('`' | '~' | '$' | '-')) => t.len() >= 2 && t.chars().all(|x| x == c),
        _ => false,
    }
}

/// 聚焦的围栏代码块：围栏行用标记色，中间的代码照常高亮。
fn fenced_job(text: &str, lang: &str, font: FontId, line_height: f32, palette: &EditorPalette, wrap_width: f32) -> LayoutJob {
    let base = TextFormat::simple(font, palette.block_text);
    let marker = TextFormat { color: palette.marker, line_height: Some(line_height), ..base.clone() };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let last = lines.len().checked_sub(1);
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    job.break_on_newline = true;
    for (i, line) in lines.iter().enumerate() {
        if is_fence_line(line) && (i == 0 || Some(i) == last) {
            job.append(line, 0.0, marker.clone());
        } else {
            code_highlight::tokenize(line, lang, |token, kind| {
                let color = match kind {
                    Kind::Plain => palette.block_text,
                    Kind::Comment => palette.src_comment,
                    Kind::String => palette.src_string,
                    Kind::Number => palette.src_number,
                    Kind::Keyword => palette.src_keyword,
                };
                job.append(token, 0.0, TextFormat { color, line_height: Some(line_height), ..base.clone() });
            });
        }
    }
    if job.sections.is_empty() {
        job.append("", 0.0, TextFormat { line_height: Some(line_height), ..base });
    }
    job
}

/// 光标是否停在已闭合代码块 / 数学块 / front matter 的结束行上（在这里回车表示块到此为止）。
fn on_closing_line(block: &Block, text: &str, caret: usize) -> bool {
    let closed = match &block.kind {
        BlockKind::CodeBlock { closed, .. } | BlockKind::MathBlock { closed, .. } => *closed,
        BlockKind::FrontMatter => text.trim_end().ends_with("---"),
        _ => false,
    };
    if !closed {
        return false;
    }
    let before = &text[..char_to_byte(text, caret)];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[line_start..].find('\n').map_or(text.len(), |i| line_start + i);
    is_fence_line(&text[line_start..line_end])
}

/// 这个块里的搜索命中：正文里的字符范围 + 是否是当前命中。
fn search_ranges(search: &Search, doc: &Document, block: &Block) -> Vec<(Range<usize>, bool)> {
    if search.is_empty() {
        return Vec::new();
    }
    let text = &doc.text;
    let (lo, hi) = (block.span.start, block.span.end);
    search
        .hits_in(lo..hi)
        .map(|(r, current)| (block.char_idx_at(text, r.start.max(lo))..block.char_idx_at(text, r.end.min(hi)), current))
        .collect()
}

/// 这一帧是否按下了某个组合键（不消费事件）。
fn key_pressed(ctx: &Context, mods: Modifiers, key: Key) -> bool {
    ctx.input(|i| {
        i.events.iter().any(|e| {
            matches!(e, Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && *modifiers == mods)
        })
    })
}

/// 按下了某个组合键就消费掉，返回是否按下。
fn consume(ctx: &Context, mods: Modifiers, key: Key) -> bool {
    ctx.input_mut(|i| i.consume_key(mods, key))
}

fn num_key(level: u8) -> Key {
    match level {
        1 => Key::Num1,
        2 => Key::Num2,
        3 => Key::Num3,
        4 => Key::Num4,
        5 => Key::Num5,
        _ => Key::Num6,
    }
}

fn is_markdown(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown")),
        true
    )
}
/// 编辑器状态。每个标签页一个；全文在 [`Document`] 里，这里只放界面状态。
pub struct Editor {
    salt: &'static str,
    /// 聚焦的块和光标（该块编辑文本里的字符下标）
    focus: Option<(BlockId, usize)>,
    /// 聚焦块里的选区（编辑文本里的字符范围）
    selection: Option<Range<usize>>,
    /// 光标是程序挪动的：要写回编辑框
    cursor_dirty: bool,
    scroll_to_cursor: bool,
    history: History,
    cache: HashMap<BlockId, CacheEntry>,
    geom: HashMap<BlockId, Geom>,
    source: source::SourceEditor,
    /// 上一帧挪到这一帧处理的输入事件（见 order_events）
    deferred: Vec<Event>,
    /// 输入法正在组字
    composing: bool,
    /// 程序设好的选区（该块编辑文本里的字符范围），下一次绘制时写进编辑框
    pending_selection: Option<Range<usize>>,
    source_mode: bool,
    /// 最近一次光标的全文字节位置：焦点块被吞掉后就近恢复用
    last_caret_byte: usize,
}

/// 只读块的排版缓存：块的内容、宽度、主题都没变就直接复用。
struct CacheEntry {
    layout: Arc<BlockLayout>,
    kind: BlockKind,
    hash: u64,
    width: u32,
    palette: EditorPalette,
    typography: Typography,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new("editor")
    }
}

impl Editor {
    pub fn new(salt: &'static str) -> Self {
        Editor {
            salt,
            focus: None,
            selection: None,
            cursor_dirty: false,
            scroll_to_cursor: false,
            history: History::default(),
            cache: HashMap::new(),
            geom: HashMap::new(),
            source: source::SourceEditor::new(salt),
            deferred: Vec::new(),
            composing: false,
            pending_selection: None,
            source_mode: false,
            last_caret_byte: 0,
        }
    }

    /// 主题或字体变了之后调用：丢掉所有排版缓存。
    pub fn invalidate(&mut self) {
        self.cache.clear();
        self.source.invalidate();
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    pub fn undo(&mut self, ctx: &Context, doc: &mut Document) -> bool {
        let Some(snap) = self.history.pop_undo() else { return false };
        self.history.push_redo(self.snapshot(ctx, doc));
        self.restore(ctx, doc, snap);
        true
    }

    pub fn redo(&mut self, ctx: &Context, doc: &mut Document) -> bool {
        let Some(snap) = self.history.pop_redo() else { return false };
        self.history.push_keep_redo(self.snapshot(ctx, doc));
        self.restore(ctx, doc, snap);
        true
    }

    /// 选中全文的 `[start, end)`（搜索定位用）。两端落在同一个块里才是选区，否则只把光标挪过去。
    pub fn select_bytes(&mut self, ctx: &Context, doc: &Document, start: usize, end: usize) {
        if self.source_mode {
            self.source.focus_at(ctx, &doc.text, start, Some(end));
            return;
        }
        let at = |b: usize| textutil::clamp_boundary(&doc.text, b);
        let (start, end) = (at(start), at(end));
        let same = match (doc.block_at_byte(start), doc.block_at_byte(end)) {
            (Some(a), Some(b)) if a == b => Some(a),
            _ => None,
        };
        if let Some(i) = same {
            let block = &doc.blocks[i];
            let a = edit_index(doc, block, block.char_idx_at(&doc.text, start));
            let b = edit_index(doc, block, block.char_idx_at(&doc.text, end));
            self.focus_edit(ctx, block.id, a);
            self.pending_selection = Some(a.min(b)..a.max(b));
        } else {
            self.jump_to(ctx, doc, start);
        }
    }

    /// 用新的全文替换（搜索替换等）：算一步撤销，光标落到 `caret`。
    pub fn replace_text(&mut self, ctx: &Context, doc: &mut Document, text: String, caret: usize) {
        if doc.text == text {
            return;
        }
        self.history.push_break(self.snapshot(ctx, doc));
        self.restore(ctx, doc, Snapshot { text, block: None, byte: caret });
    }

    /// 切换源码模式 / 所见即所得模式。两种模式共用撤销历史，光标位置互相延续。
    pub fn set_source_mode(&mut self, ctx: &Context, doc: &Document, on: bool) {
        let byte = if self.source_mode { self.source.caret_byte() } else { self.caret_byte(doc) };
        self.source_mode = on;
        if on {
            self.source.focus_at(ctx, &doc.text, byte, None);
        } else {
            self.focus = None;
            self.geom.clear();
            if let Some((id, c)) = doc.focus_at(byte).focus {
                self.set_focus(ctx, doc, id, c);
            }
        }
    }

    /// 源码模式下的撤销 / 重做：文档历史是两种模式共用的，按键要抢在编辑框自带的撤销之前处理。
    fn handle_source_keys(&mut self, ctx: &Context, doc: &mut Document) {
        if ctx.memory(|m| m.focused()) != Some(self.source.id()) {
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::Z) {
            self.undo(ctx, doc);
        } else if consume(ctx, Modifiers::CTRL, Key::Y) || consume(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::Z) {
            self.redo(ctx, doc);
        }
    }

    /// 用给定的原始输入跑一帧：画在根 Ui 上，并处理掉这一帧的输出。
    /// egui 要求每帧的输出都被处理（真实应用里由 eframe 负责），这里直接清空纹理增量。
    pub fn show_ui(
        &mut self,
        ctx: &Context,
        input: egui::RawInput,
        doc: &mut Document,
        env: &mut EditorEnv<'_>,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let output = ctx.run_ui(input, |ui| {
            actions = self.show(ui, doc, env);
        });
        output.drop_without_applying_deltas();
        actions
    }

    /// 光标在全文中的字节位置。
    pub fn caret_byte(&self, doc: &Document) -> usize {
        if self.source_mode {
            return self.source.caret_byte();
        }
        let Some((id, caret)) = self.focus else { return 0 };
        let Some(block) = doc.block(id) else { return 0 };
        byte_of(doc, block, caret)
    }

    /// 光标所在的行、列（从 1 开始）。
    pub fn caret_line_col(&self, doc: &Document) -> (usize, usize) {
        let byte = textutil::clamp_boundary(&doc.text, self.caret_byte(doc));
        let before = &doc.text[..byte];
        let col = before.rfind('\n').map_or(before.chars().count(), |i| before[i + 1..].chars().count());
        (before.matches('\n').count() + 1, col + 1)
    }

    /// 选区在全文中的字节范围。
    pub fn selection_bytes(&self, doc: &Document) -> Option<Range<usize>> {
        let ((id, _), sel) = self.focus.as_ref().zip(self.selection.as_ref())?;
        let block = doc.block(*id)?;
        Some(byte_of(doc, block, sel.start)..byte_of(doc, block, sel.end))
    }

    /// 把光标放到全文 `byte` 处（大纲跳转、搜索定位）。
    pub fn jump_to(&mut self, ctx: &Context, doc: &Document, byte: usize) {
        if self.source_mode {
            self.source.focus_at(ctx, &doc.text, byte, None);
            return;
        }
        let r = doc.focus_at(byte);
        if let Some((id, c)) = r.focus {
            self.set_focus(ctx, doc, id, c);
        }
    }

    /// 聚焦某个块，光标放在它正文的第 `cursor` 个字符前。
    pub fn focus_block(&mut self, ctx: &Context, doc: &Document, id: BlockId, cursor: usize) {
        self.set_focus(ctx, doc, id, cursor);
    }

    /// 在光标处插入 Markdown 文本（图片引用、链接等）；有选区时替换选区。
    pub fn insert_at_cursor(&mut self, ctx: &Context, doc: &mut Document, text: &str) -> bool {
        let Some((id, caret)) = self.focus else { return false };
        let Some(block) = doc.block(id).cloned() else { return false };
        let sel = self.content_selection(doc, &block);
        let content_caret = caret.saturating_sub(full_offset(&block, &doc.text));
        self.doc_edit(ctx, doc, |d| match sel {
            Some(sel) => d.replace_selection(id, Some(sel), text),
            None => d.insert_text(id, content_caret, text),
        })
        .changed
    }

    /// 插入一张已经存好的图片，`markdown` 是形如 `![](images/x.png)` 的引用。
    pub fn insert_image(&mut self, ctx: &Context, doc: &mut Document, markdown: &str) -> bool {
        self.insert_at_cursor(ctx, doc, markdown)
    }

    pub fn run_command(&mut self, ctx: &Context, doc: &mut Document, cmd: Command) -> bool {
        match cmd {
            Command::Undo => return self.undo(ctx, doc),
            Command::Redo => return self.redo(ctx, doc),
            _ => {}
        }
        let Some((id, caret)) = self.focus else { return false };
        let Some(block) = doc.block(id).cloned() else { return false };
        let caret = caret.saturating_sub(full_offset(&block, &doc.text));
        let sel = self.content_selection(doc, &block);
        let inline_ok = !block.is_code_like();
        let f: Box<dyn FnOnce(&mut Document) -> EditResult> = match cmd {
            Command::Bold if inline_ok => Box::new(move |d| d.wrap_selection(id, sel, "**")),
            Command::Italic if inline_ok => Box::new(move |d| d.wrap_selection(id, sel, "*")),
            Command::Code if inline_ok => Box::new(move |d| d.wrap_selection(id, sel, "`")),
            Command::Strike if inline_ok => Box::new(move |d| d.wrap_selection(id, sel, "~~")),
            Command::Link if inline_ok => {
                self.insert_link(ctx, doc, &block);
                return true;
            }
            Command::Heading(level) => Box::new(move |d| d.set_heading(id, level, caret)),
            Command::Quote => Box::new(move |d| d.toggle_quote(id, caret)),
            Command::BulletList => Box::new(move |d| d.toggle_list(id, false, caret)),
            Command::OrderedList => Box::new(move |d| d.toggle_list(id, true, caret)),
            Command::TaskList if !block.is_code_like() => Box::new(move |d| d.toggle_task(id, caret)),
            Command::CodeBlock => Box::new(move |d| d.insert_code_block(id, "")),
            Command::Math => Box::new(move |d| d.insert_math_block(id)),
            Command::Table => Box::new(move |d| d.insert_table(id, 3, 3)),
            Command::Rule => Box::new(move |d| d.insert_hr(id)),
            _ => return false,
        };
        self.doc_edit(ctx, doc, f).changed
    }

    /// 聚焦块的编辑框用的控件 id。所有块共用同一个：光标在块之间移动时控件的身份不变，
    /// egui 才不会把方向键当成“切换焦点控件”的导航把焦点抢走，也不会打断输入法。
    fn text_id(&self) -> Id {
        Id::unique((self.salt, "focused-block"))
    }

    /// 现在是不是源码模式。
    pub fn is_source_mode(&self) -> bool {
        self.source_mode
    }

    /// 把键盘焦点放回编辑器。点了菜单、标签栏、侧边栏之后要用：那些控件被点一下就会拿走焦点，
    /// 不收回来，接下来的输入就丢了。
    pub fn refocus(&mut self, ctx: &Context) {
        if self.source_mode {
            ctx.memory_mut(|m| m.request_focus(self.source.id()));
        } else if self.focus.is_some() {
            let text_id = self.text_id();
            ctx.memory_mut(|m| m.request_focus(text_id));
        }
    }

    /// 文档被整个换掉了（从磁盘重新加载）：丢掉排版缓存和撤销历史，把光标放到 `byte`。
    pub fn reset_at(&mut self, ctx: &Context, doc: &Document, byte: usize) {
        self.invalidate();
        self.history.clear();
        let mut byte = byte.min(doc.text.len());
        while byte > 0 && !doc.text.is_char_boundary(byte) {
            byte -= 1;
        }
        if self.source_mode {
            self.source.focus_at(ctx, &doc.text, byte, None);
        } else {
            self.focus = None;
            self.geom.clear();
            if let Some((id, cursor)) = doc.focus_at(byte).focus {
                self.set_focus(ctx, doc, id, cursor);
            }
        }
    }

    /// 当前选区，换算成正文里的字符范围。
    fn content_selection(&self, doc: &Document, block: &Block) -> Option<Range<usize>> {
        let off = full_offset(block, &doc.text);
        self.selection.clone().map(|r| r.start.saturating_sub(off)..r.end.saturating_sub(off))
    }

    fn snapshot(&self, _ctx: &Context, doc: &Document) -> Snapshot {
        if self.source_mode {
            return Snapshot { text: doc.text.clone(), block: None, byte: self.source.caret_byte() };
        }
        let (block, byte) = match self.focus {
            Some((id, caret)) => match doc.block(id) {
                Some(b) => (Some((id, caret.min(edit_len(doc, b)))), byte_of(doc, b, caret)),
                None => (None, 0),
            },
            None => (None, 0),
        };
        Snapshot { text: doc.text.clone(), block, byte }
    }

    /// 光标落到 `id` 块正文的第 `content` 个字符前，并让它的编辑框获得焦点。
    fn set_focus(&mut self, ctx: &Context, doc: &Document, id: BlockId, content: usize) {
        let (id, index) = match doc.block(id) {
            Some(b) if b.is_editable() => (id, edit_index(doc, b, content)),
            // 不可编辑的块（分隔线）：落到它后面最近的块，再不行就落到前面
            _ => {
                // 优先落到后面；只有前面有块时才落到前一块的末尾
                let target = match self.neighbour(doc, id, true) {
                    Some((next, _)) => (next, 0),
                    None => match self.neighbour(doc, id, false) {
                        Some((prev, len)) => (prev, len),
                        None => return,
                    },
                };
                target
            }
        };
        self.focus_edit(ctx, id, index);
        if let Some(b) = doc.block(id) {
            self.last_caret_byte = byte_of(doc, b, index);
        }
    }

    fn focus_edit(&mut self, ctx: &Context, id: BlockId, index: usize) {
        self.focus = Some((id, index));
        self.composing = false;
        self.pending_selection = None;
        self.selection = None;
        self.cursor_dirty = true;
        self.scroll_to_cursor = true;
        let text_id = self.text_id();
        ctx.memory_mut(|m| m.request_focus(text_id));
    }

    /// 文档里 `id` 的前一个 / 后一个可编辑块，连同它编辑文本的长度。
    fn neighbour(&self, doc: &Document, from: BlockId, forward: bool) -> Option<(BlockId, usize)> {
        let i = doc.block_index(from)?;
        let picks: Vec<usize> = if forward { (i + 1..doc.blocks.len()).collect() } else { (0..i).rev().collect() };
        picks
            .into_iter()
            .map(|k| &doc.blocks[k])
            .find(|b| b.is_editable())
            .map(|b| (b.id, edit_len(doc, b)))
    }

    fn restore(&mut self, ctx: &Context, doc: &mut Document, snap: Snapshot) {
        if self.source_mode {
            if doc.text != snap.text {
                doc.set_text(snap.text);
            }
            self.cache.clear();
            self.source.focus_at(ctx, &doc.text, snap.byte, None);
            return;
        }
        if doc.text != snap.text {
            doc.set_text(snap.text);
        }
        self.cache.clear();
        let hit = snap.block.and_then(|(id, caret)| {
            let b = doc.block(id)?;
            (caret <= edit_len(doc, b)).then_some((id, caret.saturating_sub(full_offset(b, &doc.text))))
        });
        match hit {
            Some((id, content)) => self.set_focus(ctx, doc, id, content),
            None => {
                let r = doc.focus_at(snap.byte);
                if let Some((id, c)) = r.focus {
                    self.set_focus(ctx, doc, id, c);
                }
            }
        }
        self.cursor_dirty = true;
        self.scroll_to_cursor = true;
    }

    /// 执行一条会改文档的命令：先留快照，再按结果挪光标。
    fn doc_edit(&mut self, ctx: &Context, doc: &mut Document, f: impl FnOnce(&mut Document) -> EditResult) -> EditResult {
        let snap = self.snapshot(ctx, doc);
        // 记下当前焦点块的位置：这次编辑把它吞掉时就近恢复
        let was_at = self.focus.and_then(|(id, _)| doc.block(id)).map(|b| b.span.start);
        let r = f(doc);
        if r.changed {
            self.history.push_break(snap);
            self.cache.retain(|id, _| doc.block(*id).is_some());
        }
        if let Some((id, c)) = r.focus {
            self.set_focus(ctx, doc, id, c);
            self.cursor_dirty = true;
        } else if self.focus.is_some_and(|f| doc.block(f.0).is_none()) {
            self.recover_focus(ctx, doc, was_at);
            self.cursor_dirty = true;
        }
        r
    }

    /// 焦点块被编辑吞掉（合并、结构重排）后，从它原来的位置就近找回焦点。
    fn recover_focus(&mut self, ctx: &Context, doc: &mut Document, was_at: Option<usize>) {
        let byte = was_at.or(Some(self.last_caret_byte)).unwrap_or(0).min(doc.text.len());
        if let Some((nid, c)) = doc.focus_at(byte).focus {
            self.set_focus(ctx, doc, nid, c);
        }
    }

    /// 提交编辑框里的输入。`shown` 是编辑框这一帧显示的文字，`caret` 是其中的光标，
    /// `kind` 说明这次改动是怎么来的（决定撤销时能否和上一步合并）。
    /// 文档没有被改写、光标也没被挪动时不去动编辑框的光标状态（否则会打断输入法）。
    #[allow(clippy::too_many_arguments)]
    fn commit_typed(
        &mut self,
        ctx: &Context,
        doc: &mut Document,
        id: BlockId,
        shown: &str,
        caret: usize,
        kind: EditKind,
        f: impl FnOnce(&mut Document) -> EditResult,
    ) {
        let block = Some(id);
        // 记下焦点块的位置：这次编辑把它吞掉时就近恢复
        let was_at = doc.block(id).map(|b| b.span.start);
        let now = ctx.input(|i| i.time);
        let merge = kind != EditKind::Other && self.history.continues(block, now, doc.text.len(), kind);
        let snap = if merge { None } else { Some(self.snapshot(ctx, doc)) };
        let r = f(doc);
        if !r.changed {
            return;
        }
        match snap {
            Some(snap) => self.history.push(snap, block, now, kind),
            None => self.history.touch(now),
        }
        self.cache.retain(|k, _| doc.block(*k).is_some());
        if let Some((nid, c)) = r.focus {
            let same = nid == id
                && doc.block(nid).is_some_and(|b| &*edit_text(doc, b) == shown)
                && doc.block(nid).is_some_and(|b| edit_index(doc, b, c) == caret);
            if same {
                self.focus = Some((nid, caret));
            } else {
                self.set_focus(ctx, doc, nid, c);
            }
        } else if doc.block(id).is_none() {
            // 焦点块被这次编辑吞掉了：从它原来的位置就近找回
            self.recover_focus(ctx, doc, was_at);
        }
    }
    fn insert_link(&mut self, ctx: &Context, doc: &mut Document, block: &Block) {
        let id = block.id;
        match self.content_selection(doc, block) {
            Some(range) => {
                let (a, b) = (range.start, range.end);
                let text = edit_text(doc, block);
                let off = full_offset(block, &doc.text);
                let selected = &text[char_to_byte(&text, a + off)..char_to_byte(&text, b + off)];
                let with_link = format!("[{selected}](url)");
                self.doc_edit(ctx, doc, |d| d.replace_selection(id, Some(a..b), &with_link));
            }
            None => {
                let caret = self.focus.map_or(0, |f| f.1).saturating_sub(full_offset(block, &doc.text));
                self.doc_edit(ctx, doc, |d| d.insert_text(id, caret, "[](url)"));
                self.set_focus(ctx, doc, id, caret + 1);
            }
        }
    }

    /// 取某个只读块的排版（能用缓存就用缓存）。
    fn layout_of(
        &mut self,
        ctx: &Context,
        doc: &Document,
        block: &Block,
        width: f32,
        env: &mut EditorEnv<'_>,
        look: &Look<'_>,
    ) -> Arc<BlockLayout> {
        let text = edit_text(doc, block);
        let hash = hash_text(&text);
        if let Some(e) = self.cache.get(&block.id) {
            let fresh = !e.layout.settling
                && e.kind == block.kind
                && e.hash == hash
                && e.width == width.to_bits()
                && e.palette == *look.palette
                && e.typography == *look.typography;
            if fresh {
                return Arc::clone(&e.layout);
            }
        }
        let mut layout_env = view::LayoutEnv { look: *look, images: env.images, dir: env.dir };
        let layout = Arc::new(view::layout(ctx, block, &text, width, &mut layout_env));
        self.cache.insert(
            block.id,
            CacheEntry {
                layout: Arc::clone(&layout),
                kind: block.kind.clone(),
                hash,
                width: width.to_bits(),
                palette: look.palette.clone(),
                typography: look.typography.clone(),
            },
        );
        layout
    }

    /// 画编辑器，返回要交给应用处理的事。
    pub fn show(&mut self, ui: &mut Ui, doc: &mut Document, env: &mut EditorEnv<'_>) -> Vec<Action> {
        let ctx = ui.ctx().clone();
        let mut actions = Vec::new();
        env.images.poll(&ctx);
        // 上一帧挪过来的输入事件放回队列最前面，先于这一帧的新事件被处理
        if !self.deferred.is_empty() {
            let mut merged = std::mem::take(&mut self.deferred);
            ctx.input_mut(|i| {
                merged.extend(i.events.drain(..));
                i.events = merged;
            });
        }
        self.track_ime(&ctx);

        if env.source_mode {
            self.source_mode = true;
            self.handle_source_keys(&ctx, doc);
            self.source.show(ui, doc, &mut self.history, &Look::new(env.palette, env.typography));
            return actions;
        }
        self.source_mode = false;

        // 焦点所在的块没了（撤销、从源码模式切回来）：从光标原来的位置就近找回，实在不行才落到文首
        if self.focus.is_none_or(|(id, _)| doc.block(id).is_none()) {
            let recovered = if self.focus.is_some() {
                let byte = self.last_caret_byte.min(doc.text.len());
                match doc.focus_at(byte).focus {
                    Some((nid, c)) => {
                        self.set_focus(&ctx, doc, nid, c);
                        true
                    }
                    None => false,
                }
            } else {
                false
            };
            if !recovered {
                match doc.blocks.first().filter(|b| b.is_editable()) {
                    Some(b) => self.focus_edit(&ctx, b.id, 0),
                    None => return actions,
                }
            }
        }
        self.handle_keys(&ctx, doc, env, &mut actions);

        let scroll_id = Id::unique((self.salt, "doc-scroll"));
        egui::ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let avail = ui.available_rect_before_wrap();
                let width = env.max_width.map_or(avail.width(), |w| avail.width().min(w)).max(1.0);
                let left = avail.left() + ((avail.width() - width) / 2.0).max(0.0);
                let top = ui.cursor().top();
                let rect = Rect::from_min_size(pos2(left, top), vec2(width, avail.bottom() - top));
                let builder = UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min));
                ui.scope_builder(builder, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.set_width(width);
                    let look = Look::new(env.palette, env.typography);
                    self.draw_blocks(ui, doc, env, &look, width, &mut actions);
                });
            });

        self.handle_dropped(&ctx, ui, doc, env, &mut actions);
        self.handle_paste_image(&ctx, ui, doc, env, &mut actions);

        // 点到别处、菜单关掉之后焦点是空的：把焦点收回编辑器（别的控件有焦点时不动）
        if ctx.memory(|m| m.focused()).is_none() {
            if self.focus.is_some() {
                let text_id = self.text_id();
                ctx.memory_mut(|m| m.request_focus(text_id));
            }
        }
        actions
    }

    fn draw_blocks(&mut self, ui: &mut Ui, doc: &mut Document, env: &mut EditorEnv<'_>, look: &Look<'_>, width: f32, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        self.geom.clear();
        ui.add_space(look.metrics.em * 0.8);
        let mut blocks = doc.blocks.clone();
        let mut version = doc.version;
        let mut text_len = doc.text.len();
        // 一帧里只放一个编辑框（所有聚焦块共用同一个控件 id）
        let mut edit_drawn = false;
        let mut refreshed = 0usize;
        let mut i = 0usize;
        while let Some(block) = blocks.get(i).cloned() {
            let prev = i.checked_sub(1).map(|k| &blocks[k].kind);
            let next = blocks.get(i + 1).map(|b| &b.kind);
            ui.add_space(view::space_before(&look.metrics, &block.kind, prev, next));
            let focused = !edit_drawn && self.focus.is_some_and(|f| f.0 == block.id);
            edit_drawn |= focused;
            let geom = if focused {
                self.draw_focused(ui, doc, env, look, &block, width, actions)
            } else {
                self.draw_readonly(ui, doc, env, look, &block, width, actions)
            };
            if let Some(g) = geom {
                self.geom.insert(block.id, g);
            }
            if doc.version == version {
                i += 1;
                continue;
            }
            // 画这个块的时候正文被改了（输入、回车、勾选任务），列表里后面的块记的位置已经作废。
            // 不能拿旧位置接着画（会切到汉字中间），也不能就此停笔（后面的内容会缺一帧，看起来就是闪屏）：
            // 换成改过之后的新列表，跳过这个块现在占的范围，从它后面接着画。
            refreshed += 1;
            if refreshed > 8 {
                break;
            }
            let after = (block.span.end as isize + doc.text.len() as isize - text_len as isize).max(0) as usize;
            blocks = doc.blocks.clone();
            version = doc.version;
            text_len = doc.text.len();
            i = blocks.iter().position(|b| b.span.start >= after).unwrap_or(blocks.len());
        }
        // 正文下方的空白：点这里把光标放到文末
        ui.add_space(look.metrics.em * 1.5);
        let rest = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rest, Sense::click());
        if response.clicked() {
            self.doc_edit(&ctx, doc, |d| d.blank_at_end());
        }
    }

    fn draw_readonly(
        &mut self,
        ui: &mut Ui,
        doc: &mut Document,
        env: &mut EditorEnv<'_>,
        look: &Look<'_>,
        block: &Block,
        width: f32,
        actions: &mut Vec<Action>,
    ) -> Option<Geom> {
        let ctx = ui.ctx().clone();
        let layout = self.layout_of(&ctx, doc, block, width, env, look);
        let (rect, response) = ui.allocate_exact_size(layout.size, Sense::click());
        if layout.settling {
            ctx.request_repaint();
        }
        let local = response.hover_pos().map(|p| p - rect.min);
        let point = local.map(|l| pos2(l.x, l.y));
        let over_link = local.is_some_and(|l| layout.link_at(l).is_some());
        let over_box = point.is_some_and(|p| layout.checkbox.is_some_and(|r| r.contains(p)));
        let over_text = point.is_some_and(|p| layout.hits.first().is_some_and(|h| h.rect().contains(p)));
        let response = if over_link || over_box {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else if over_text {
            response.on_hover_cursor(CursorIcon::Text)
        } else {
            response
        };

        if ui.is_rect_visible(rect) {
            view::paint_back(ui, &layout, rect.min, look);
            let ranges = search_ranges(env.search, doc, block);
            if !ranges.is_empty() {
                let painter = ui.painter_at(rect);
                for (range, current) in ranges {
                    let color = if current { env.palette.search_current } else { env.palette.search_hit };
                    for r in layout.source_range_rects(range) {
                        painter.rect_filled(r.translate(rect.min.to_vec2()), CornerRadius::same(2), color);
                    }
                }
            }
            view::paint_front(ui, &layout, rect.min, look);
        }

        if response.clicked() {
            if let Some(l) = local {
                // Alt+点击：不打开链接，而是把光标放进链接文字里
                let alt = ctx.input(|i| i.modifiers.alt);
                let link = if alt { None } else { layout.link_at(l) };
                if let Some(i) = link {
                    actions.push(Action::OpenUrl(layout.links[i].url.clone()));
                    return Some(Geom { rect, text: GeomText::Readonly(layout, full_offset(block, &doc.text)) });
                }
                if layout.checkbox.is_some_and(|r| r.contains(pos2(l.x, l.y))) {
                    let id = block.id;
                    self.doc_edit(&ctx, doc, |d| d.toggle_checkbox(id));
                } else {
                    let cursor = layout.image_at(l).or_else(|| layout.char_at(l)).unwrap_or(0);
                    self.set_focus(&ctx, doc, block.id, cursor);
                }
            }
        }
        if response.secondary_clicked() {
            if let Some(l) = local {
                let cursor = layout.image_at(l).or_else(|| layout.char_at(l)).unwrap_or(0);
                self.set_focus(&ctx, doc, block.id, cursor);
            }
        }
        response.context_menu(|ui| self.context_menu(ui, doc, actions));
        Some(Geom { rect, text: GeomText::Readonly(layout, full_offset(block, &doc.text)) })
    }
    /// 画聚焦的块：一个 `TextEdit`，左边留出结构标记的位置。
    #[allow(clippy::too_many_arguments)]
    fn draw_focused(
        &mut self,
        ui: &mut Ui,
        doc: &mut Document,
        env: &mut EditorEnv<'_>,
        look: &Look<'_>,
        block: &Block,
        width: f32,
        actions: &mut Vec<Action>,
    ) -> Option<Geom> {
        let ctx = ui.ctx().clone();
        let id = block.id;
        let text_id = self.text_id();
        let chrome = view::chrome(&ctx, &block.kind, look);
        let mut text = edit_text(doc, block).into_owned();
        let caret = self.focus.map_or(0, |f| f.1).min(text.chars().count());

        if self.cursor_dirty {
            let mut state = TextEdit::load_state(&ctx, text_id).unwrap_or_default();
            let last = text.chars().count();
            let range = self.pending_selection.take().map_or_else(
                || CCursorRange::one(CCursor::new(caret.min(last))),
                |r| CCursorRange::two(CCursor::new(r.start.min(last)), CCursor::new(r.end.min(last))),
            );
            state.cursor.set_char_range(Some(range));
            TextEdit::store_state(&ctx, text_id, state);
            self.cursor_dirty = false;
        }

        let ranges = search_ranges(env.search, doc, block);
        let palette = env.palette.clone();
        let scroll_to_cursor = std::mem::take(&mut self.scroll_to_cursor);

        // 先占住绘制顺序里的位置：底色在文字下面，搜索高亮夹在底色和文字中间
        let bg_slot = ui.painter().add(Shape::Noop);
        let slots: Vec<_> = ranges.iter().map(|_| ui.painter().add(Shape::Noop)).collect();

        let top = ui.cursor().top();
        let left = ui.cursor().left();
        let text_w = width - chrome.x - chrome.right;
        let kind = block.kind.clone();
        let look = *look;
        let font_ctx = ctx.clone();
        let mut layouter = move |_: &Ui, buf: &dyn TextBuffer, wrap_width: f32| -> Arc<Galley> {
            let job = edit_job(&kind, buf.as_str(), if wrap_width.is_finite() { wrap_width } else { text_w }, &look);
            font_ctx.fonts_mut(|f| f.layout_job(job))
        };

        let pasted = ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Paste(_))));
        let mut out: Option<_> = None;
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(pos2(left, top), vec2(width, ui.available_height())))
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.set_width(width);
                ui.add_space(chrome.pad_y);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.add_space(chrome.x);
                    let avail = ui.available_rect_before_wrap();
                    let inner = UiBuilder::new()
                        .max_rect(Rect::from_min_size(avail.min, vec2(text_w, avail.height())))
                        .layout(Layout::top_down(Align::Min));
                    ui.scope_builder(inner, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        let output = TextEdit::multiline(&mut text)
                            .id(text_id)
                            .frame(Frame::NONE)
                            .desired_width(f32::INFINITY)
                            .desired_rows(1)
                            .lock_focus(true)
                            .event_filter(EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: false })
                            .return_key(None::<KeyboardShortcut>)
                            .layouter(&mut layouter)
                            .show(ui);
                        out = Some(output);
                    });
                });
                ui.add_space(chrome.pad_y);
            },
        );
        let Some(out) = out else { return None };
        let response = out.response.response.clone();
        let rect = Rect::from_min_max(pos2(left, top), pos2(left + width, ui.cursor().top()));

        let shapes = view::background_shapes(&chrome, rect, look.palette);
        ui.painter().set(bg_slot, Shape::Vec(shapes));
        if ui.is_rect_visible(rect) {
            for shape in view::marker_shapes(&ctx, &chrome, rect.min, &look) {
                ui.painter().add(shape);
            }
        }

        let off = full_offset(block, &doc.text);
        for (slot, (range, current)) in slots.into_iter().zip(&ranges) {
            let color = if *current { palette.search_current } else { palette.search_hit };
            let rects = view::range_rects(&out.galley, range.start + off, range.end + off);
            let shapes: Vec<Shape> = rects
                .into_iter()
                .map(|r| Shape::rect_filled(r.expand(1.0).translate(out.galley_pos.to_vec2()), CornerRadius::same(2), color))
                .collect();
            ui.painter().set(slot, Shape::Vec(shapes));
        }

        let caret_now = out.cursor_range.as_ref().map_or(caret, |r| r.primary.index.0).min(text.chars().count());
        self.selection = out
            .cursor_range
            .as_ref()
            .filter(|r| !r.is_empty())
            .map(|r| r.primary.index.0.min(r.secondary.index.0)..r.primary.index.0.max(r.secondary.index.0));

        if response.changed() {
            let kind = block.kind.clone();
            // 这次是输入、删除，还是别的（粘贴）：决定撤销时能否和上一步合并
            let (old, new) = (edit_len(doc, block), text.chars().count());
            let how = if pasted {
                EditKind::Other
            } else if new > old {
                EditKind::Type
            } else if new < old {
                EditKind::Delete
            } else {
                EditKind::Other
            };
            self.commit_typed(&ctx, doc, id, &text, caret_now, how, |d| {
                if full_source(&kind) {
                    d.commit_source(id, &text, caret_now)
                } else {
                    d.commit_block(id, &text, Some(caret_now), false, false)
                }
            });
        } else if self.focus.is_some_and(|f| f.0 == id) {
            self.focus = Some((id, caret_now));
        }

        if response.has_focus() && self.handle_enter(&ctx, ui, doc, id, &text, caret_now) {
            let _ = actions;
        }
        if scroll_to_cursor {
            let caret_rect = out.galley.pos_from_cursor(CCursor::new(caret_now)).translate(out.galley_pos.to_vec2());
            ui.scroll_to_rect(caret_rect, None);
        }

        Some(Geom { rect, text: GeomText::Edit { galley: out.galley.clone(), pos: out.galley_pos - rect.min } })
    }

    /// 回车 / Shift+回车 / Ctrl+回车。`text` 和 `caret` 是编辑框当前的文字和光标。返回是否处理了。
    fn handle_enter(&mut self, ctx: &Context, ui: &Ui, doc: &mut Document, id: BlockId, text: &str, caret: usize) -> bool {
        // 输入法正在组字时的回车是确认候选，不是换行
        if ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_)))) {
            return false;
        }
        let soft = consume(ctx, Modifiers::SHIFT, Key::Enter);
        let ctrl = consume(ctx, Modifiers::CTRL, Key::Enter);
        let plain = consume(ctx, Modifiers::NONE, Key::Enter);
        if !(soft || ctrl || plain) {
            return false;
        }
        let Some(block) = doc.block(id).cloned() else { return false };
        let full = full_source(&block.kind);
        if block.is_single_line() {
            self.doc_edit(ctx, doc, |d| d.enter_after_block(id));
            return true;
        }
        // 在闭合块的结束行上回车：块到此为止
        if full && on_closing_line(&block, text, caret) {
            self.doc_edit(ctx, doc, |d| d.paragraph_after(id));
            return true;
        }
        if ctrl {
            self.doc_edit(ctx, doc, |d| d.paragraph_after(id));
            return true;
        }
        // 在光标处插入换行（有选区就替换掉）
        let (a, b) = self.selection.clone().map_or((caret, caret), |r| (r.start.min(r.end), r.start.max(r.end)));
        let mut new = String::with_capacity(text.len() + 1);
        new.push_str(&text[..char_to_byte(text, a)]);
        new.push('\n');
        new.push_str(&text[char_to_byte(text, b)..]);
        let cursor = a + 1;
        let enter = !block.is_code_like();
        self.commit_typed(ctx, doc, id, text, cursor, EditKind::Other, |d| {
            if full {
                d.commit_source(id, &new, cursor)
            } else {
                d.commit_block(id, &new, Some(cursor), enter, soft)
            }
        });
        true
    }

    fn handle_keys(&mut self, ctx: &Context, doc: &mut Document, _env: &mut EditorEnv<'_>, actions: &mut Vec<Action>) {
        let Some((id, caret)) = self.focus else { return };
        if ctx.memory(|m| m.focused()) != Some(self.text_id()) {
            return;
        }
        self.order_events(ctx);
        // 输入法正在组字：按键是在操作候选窗，不是对文本的编辑，这里一概不拦截
        if self.composing || ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_)))) {
            return;
        }
        // 撤销 / 重做统一走文档历史：按键在编辑框处理之前先在这里消费掉
        if consume(ctx, Modifiers::CTRL, Key::Z) {
            self.undo(ctx, doc);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::Y) || consume(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::Z) {
            self.redo(ctx, doc);
            return;
        }
        let Some(block) = doc.block(id).cloned() else { return };
        let sel = self.content_selection(doc, &block);
        let content_caret = caret.saturating_sub(full_offset(&block, &doc.text));
        let inline_ok = !block.is_code_like();

        let mut command: Option<Box<dyn FnOnce(&mut Document) -> EditResult>> = None;
        let mut extra: Option<Action> = None;
        if inline_ok && consume(ctx, Modifiers::CTRL, Key::B) {
            command = Some(Box::new(move |d| d.wrap_selection(id, sel, "**")));
        } else if inline_ok && consume(ctx, Modifiers::CTRL, Key::I) {
            command = Some(Box::new(move |d| d.wrap_selection(id, sel, "*")));
        } else if inline_ok && consume(ctx, Modifiers::CTRL, Key::E) {
            command = Some(Box::new(move |d| d.wrap_selection(id, sel, "`")));
        } else if inline_ok && consume(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::X) {
            command = Some(Box::new(move |d| d.wrap_selection(id, sel, "~~")));
        } else if consume(ctx, Modifiers::CTRL, Key::K) {
            if inline_ok {
                self.insert_link(ctx, doc, &block);
                return;
            }
            return;
        } else if consume(ctx, Modifiers::CTRL, Key::Num0) {
            command = Some(Box::new(move |d| d.set_heading(id, 0, content_caret)));
        } else {
            for level in 1..=6u8 {
                if consume(ctx, Modifiers::CTRL, num_key(level)) {
                    command = Some(Box::new(move |d| d.set_heading(id, level, content_caret)));
                    break;
                }
            }
        }
        if command.is_none() && extra.is_none() {
            if consume(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::Q) {
                command = Some(Box::new(move |d| d.toggle_quote(id, content_caret)));
            } else if consume(ctx, Modifiers::CTRL, Key::OpenBracket) {
                if block.kind.is_list_item() {
                    command = Some(Box::new(move |d| d.indent_item(id, false)));
                }
            } else if consume(ctx, Modifiers::CTRL, Key::CloseBracket) {
                if block.kind.is_list_item() {
                    command = Some(Box::new(move |d| d.indent_item(id, true)));
                }
            } else if consume(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::K) {
                command = Some(Box::new(move |d| d.insert_code_block(id, "")));
            } else if consume(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::M) {
                command = Some(Box::new(move |d| d.insert_math_block(id)));
            } else if consume(ctx, Modifiers::CTRL, Key::T) {
                command = Some(Box::new(move |d| d.insert_table(id, 3, 3)));
            } else if consume(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::T) {
                command = Some(Box::new(move |d| d.toggle_task(id, content_caret)));
            } else if consume(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::H) {
                command = Some(Box::new(move |d| d.insert_hr(id)));
            } else if consume(ctx, Modifiers::CTRL | Modifiers::SHIFT, Key::I) {
                extra = Some(Action::PickImage);
            }
        }
        if let Some(f) = command {
            self.doc_edit(ctx, doc, f);
            return;
        }
        if let Some(a) = extra {
            actions.push(a);
            return;
        }

        let len = edit_len(doc, &block);
        let no_sel = self.selection.is_none();
        // 退格 / 删除在块的首尾：并入相邻的块
        if no_sel && !full_source(&block.kind) {
            if caret == 0 && consume(ctx, Modifiers::NONE, Key::Backspace) {
                self.doc_edit(ctx, doc, |d| d.backspace_at_start(id));
                return;
            }
            if caret >= len && consume(ctx, Modifiers::NONE, Key::Delete) {
                self.doc_edit(ctx, doc, |d| d.delete_at_end(id));
                return;
            }
        }

        let (row, rows) = self.geom.get(&id).map_or((0, 1), |g| (g.row_of(caret).unwrap_or(0), g.rows().max(1)));
        let page_up = consume(ctx, Modifiers::NONE, Key::PageUp);
        let page_down = !page_up && consume(ctx, Modifiers::NONE, Key::PageDown);
        if page_up || page_down {
            self.move_vertical(ctx, doc, page_up, true);
            return;
        }
        if key_pressed(ctx, Modifiers::NONE, Key::ArrowUp) && row == 0 {
            consume(ctx, Modifiers::NONE, Key::ArrowUp);
            self.move_vertical(ctx, doc, true, false);
            return;
        }
        if key_pressed(ctx, Modifiers::NONE, Key::ArrowDown) && row + 1 >= rows {
            consume(ctx, Modifiers::NONE, Key::ArrowDown);
            self.move_vertical(ctx, doc, false, false);
            return;
        }
        if key_pressed(ctx, Modifiers::NONE, Key::ArrowLeft) && no_sel && caret == 0 {
            consume(ctx, Modifiers::NONE, Key::ArrowLeft);
            self.move_horizontal(ctx, doc, false);
            return;
        }
        if key_pressed(ctx, Modifiers::NONE, Key::ArrowRight) && no_sel && caret >= len {
            consume(ctx, Modifiers::NONE, Key::ArrowRight);
            self.move_horizontal(ctx, doc, true);
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::Home) {
            if let Some(b) = doc.blocks.iter().find(|b| b.is_editable()) {
                self.set_focus(ctx, doc, b.id, 0);
            }
            return;
        }
        if consume(ctx, Modifiers::CTRL, Key::End) {
            if let Some(b) = doc.blocks.iter().rev().find(|b| b.is_editable()) {
                let last = edit_len(doc, b);
                self.set_focus(ctx, doc, b.id, last);
            }
            return;
        }

        // Tab：列表项缩进 / 反缩进；其它块里不做事；代码块留给编辑框插入制表符
        if !block.is_code_like() {
            let tab = consume(ctx, Modifiers::NONE, Key::Tab);
            let shift_tab = !tab && consume(ctx, Modifiers::SHIFT, Key::Tab);
            // 两个键都吞掉（不把焦点移到别的控件上），但只有列表项才真的改变缩进
            if (tab || shift_tab) && block.kind.is_list_item() {
                self.doc_edit(ctx, doc, |d| d.indent_item(id, tab));
            }
        }
    }

    /// 编辑框一帧之内一次性处理完所有输入事件，所以同一帧里“先打字、再按某个键”时，
    /// 这里看到的光标和选区还是上一帧的。为了让顺序正确：
    ///
    /// * 排在文字输入之后的按键事件挪到下一帧（那时光标是新的），到时再判断是拦截还是放行；
    /// * 回车之后同一帧的输入属于回车产生的新块，也挪到下一帧。
    ///
    /// 挪走的事件在下一帧开头的 [`Self::show`] 里放回输入队列最前面。
    fn order_events(&mut self, ctx: &Context) {
        let typed =
            |e: &Event| matches!(e, Event::Text(_) | Event::Paste(_) | Event::MiddleClickPaste { .. } | Event::Ime(_));
        let is_key = |e: &Event| matches!(e, Event::Key { .. });
        let moved = ctx.input_mut(|i| {
            let enter = i.events.iter().position(|e| matches!(e, Event::Key { key: Key::Enter, pressed: true, .. }));
            // 回车之后还有按键或文字输入：从回车之后切开
            let after_enter = match enter {
                Some(k) if i.events[k + 1..].iter().any(|e| typed(e) || is_key(e)) => Some(k + 1),
                _ => None,
            };
            let first_text = i.events.iter().position(typed);
            let mut moved = Vec::new();
            let events = std::mem::take(&mut i.events);
            i.events.reserve(events.len());
            for (n, e) in events.into_iter().enumerate() {
                // 回车本身留在这一帧：它在文字之后，绘制完再处理时用的就是新光标
                let late_key = is_key(&e)
                    && !matches!(e, Event::Key { key: Key::Enter, .. })
                    && first_text.is_some_and(|t| n >= t);
                if late_key || after_enter.is_some_and(|s| n >= s) && (typed(&e) || is_key(&e)) {
                    moved.push(e);
                } else {
                    i.events.push(e);
                }
            }
            moved
        });
        if !moved.is_empty() {
            self.deferred = moved;
            // 这些事件要等到下一帧才处理，所以必须有下一帧
            ctx.request_repaint();
        }
    }

    /// 跟踪输入法是否正在组字。
    fn track_ime(&mut self, ctx: &Context) {
        ctx.input(|i| {
            for e in &i.events {
                match e {
                    Event::Ime(ImeEvent::Preedit { text, .. }) => self.composing = !text.is_empty(),
                    Event::Ime(ImeEvent::Commit(_)) => self.composing = false,
                    Event::Text(_) => self.composing = false,
                    _ => {}
                }
            }
        });
    }
    /// 上 / 下移动光标。非翻页时只有光标已经在本块最上（下）一行才跨到相邻的块。
    fn move_vertical(&mut self, ctx: &Context, doc: &mut Document, up: bool, page: bool) {
        let Some((id, caret)) = self.focus else { return };
        let Some(geom) = self.geom.get(&id).cloned() else { return };
        let Some(caret_rect) = geom.caret_rect(caret) else { return };
        let Some(row) = geom.row_of(caret) else { return };
        let rows = geom.rows().max(1);
        let x = caret_rect.center().x;
        let step = if page { PAGE_ROWS } else { 1 };
        let within = if up { row.checked_sub(step) } else { (row + step < rows).then_some(row + step) };
        if let Some(r) = within {
            if page {
                if let Some(index) = geom.index_at_row(x - geom.rect.left(), r) {
                    self.focus_edit(ctx, id, index);
                }
            }
            return;
        }
        if !page {
            let at_edge = if up { row == 0 } else { row + 1 >= rows };
            if !at_edge {
                return;
            }
        }
        // 跨块
        let Some((next, next_len)) = self.neighbour(doc, id, !up) else {
            // 文档最后一块是代码块之类：在后面补一个段落
            let last_code = doc.blocks.last().is_some_and(|b| b.id == id)
                && doc.block(id).is_some_and(|b| b.is_code_like() || full_source(&b.kind));
            if !up && last_code {
                self.doc_edit(ctx, doc, |d| d.paragraph_after(id));
            }
            return;
        };
        let target = self.geom.get(&next).cloned();
        let index = match &target {
            Some(g) if g.rows() > 0 => {
                let r = if up { g.rows() - 1 } else { 0 };
                g.index_at_row(x - g.rect.left(), r).unwrap_or(if up { g.len() } else { 0 })
            }
            _ => if up { next_len } else { 0 },
        };
        self.focus_edit(ctx, next, index);
    }

    fn move_horizontal(&mut self, ctx: &Context, doc: &Document, forward: bool) {
        let Some((id, caret)) = self.focus else { return };
        if self.selection.is_some() {
            return;
        }
        let len = doc.block(id).map_or(0, |b| edit_len(doc, b));
        if forward && caret < len || !forward && caret > 0 {
            return;
        }
        let Some((next, next_len)) = self.neighbour(doc, id, forward) else { return };
        self.focus_edit(ctx, next, if forward { 0 } else { next_len });
    }

    fn handle_paste_image(&mut self, ctx: &Context, ui: &Ui, doc: &mut Document, env: &mut EditorEnv<'_>, actions: &mut Vec<Action>) {
        let images_pasted: Vec<Arc<egui::ColorImage>> = ui
            .input(|i| i.events.iter().filter_map(|e| if let Event::PasteImage(img) = e { Some(Arc::clone(img)) } else { None }).collect());
        for image in images_pasted {
            match images::import_clipboard(&image, doc.dir().as_deref(), env.image_dir_name, env.stamp) {
                Ok(markdown) => {
                    self.insert_at_cursor(ctx, doc, &markdown);
                }
                Err(e) => actions.push(Action::Notify(format!("粘贴图片失败：{e}"))),
            }
        }
    }

    fn handle_dropped(&mut self, ctx: &Context, ui: &Ui, doc: &mut Document, env: &mut EditorEnv<'_>, actions: &mut Vec<Action>) {
        let dropped: Vec<PathBuf> =
            ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        for path in dropped {
            if is_markdown(&path) {
                actions.push(Action::OpenFile(path));
            } else if images::is_image_path(&path) {
                match images::import_file(&path, doc.dir().as_deref(), env.image_dir_name) {
                    Ok(markdown) => {
                        self.insert_at_cursor(ctx, doc, &markdown);
                    }
                    Err(e) => actions.push(Action::Notify(format!("无法导入图片：{e}"))),
                }
            } else {
                let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                let markdown = format!("[{name}]({})", path.display().to_string().replace('\\', "/"));
                self.insert_at_cursor(ctx, doc, &markdown);
            }
        }
    }

    fn context_menu(&mut self, ui: &mut Ui, doc: &mut Document, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        let item = |ui: &mut Ui, label: &str| ui.add(egui::Button::new(label).frame(false)).clicked();
        if item(ui, "撤销") {
            self.undo(&ctx, doc);
            ui.close();
        }
        if item(ui, "重做") {
            self.redo(&ctx, doc);
            ui.close();
        }
        ui.separator();
        if item(ui, "剪切") {
            ctx.send_viewport_cmd(ViewportCommand::RequestCut);
            ui.close();
        }
        if item(ui, "复制") {
            ctx.send_viewport_cmd(ViewportCommand::RequestCopy);
            ui.close();
        }
        if item(ui, "粘贴") {
            ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
            ui.close();
        }
        ui.separator();
        for (label, cmd) in [
            ("加粗", Command::Bold),
            ("斜体", Command::Italic),
            ("行内代码", Command::Code),
            ("删除线", Command::Strike),
            ("链接", Command::Link),
        ] {
            if item(ui, label) {
                self.run_command(&ctx, doc, cmd);
                ui.close();
            }
        }
        ui.separator();
        for level in 1..=6u8 {
            if item(ui, &format!("标题 {level}")) {
                self.run_command(&ctx, doc, Command::Heading(level));
                ui.close();
            }
        }
        if item(ui, "正文") {
            self.run_command(&ctx, doc, Command::Heading(0));
            ui.close();
        }
        for (label, cmd) in [
            ("引用", Command::Quote),
            ("无序列表", Command::BulletList),
            ("有序列表", Command::OrderedList),
            ("任务列表", Command::TaskList),
            ("代码块", Command::CodeBlock),
            ("数学公式块", Command::Math),
            ("表格", Command::Table),
            ("分隔线", Command::Rule),
        ] {
            if item(ui, label) {
                self.run_command(&ctx, doc, cmd);
                ui.close();
            }
        }
        ui.separator();
        if item(ui, "插入图片…") {
            actions.push(Action::PickImage);
            ui.close();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{EditorPalette, Typography};
    use egui::{Pos2, RawInput};

    fn snap(text: &str, block: Option<BlockId>, byte: usize) -> Snapshot {
        Snapshot { text: text.to_owned(), block: block.map(|id| (id, 0)), byte }
    }

    #[test]
    fn history_merges_a_typing_burst() {
        let mut h = History::default();
        let block = Some(BlockId(7));
        // 第一笔：没有正在进行的输入串，必须留快照
        assert!(!h.continues(block, 0.0, 0, EditKind::Type));
        h.push(snap("", block, 0), block, 0.0, EditKind::Type);
        assert_eq!(h.undo.len(), 1);
        // 同一块、同一种输入、半秒后、只改了几个字节：并入
        assert!(h.continues(block, 0.5, 3, EditKind::Type));
        h.touch(0.5);
        assert_eq!(h.undo.len(), 1);
        // 输入种类变了（比如接着按退格）：另起一步
        assert!(!h.continues(block, 0.6, 3, EditKind::Delete));
        // 换了块：另起一步
        assert!(!h.continues(Some(BlockId(8)), 0.6, 3, EditKind::Type));
        // 间隔超过 1 秒：另起一步
        assert!(!h.continues(block, 1.6, 3, EditKind::Type));
        // 同一块但这一串已经改了太多：另起一步
        assert!(!h.continues(block, 0.8, MERGE_BYTES + 1, EditKind::Type));
        // 命令和回车之后不接输入串
        h.push_break(snap("abcd", block, 0));
        assert!(!h.continues(block, 2.0, 4, EditKind::Type));
        assert_eq!(h.undo.len(), 2);
    }

    #[test]
    fn history_undo_redo_round_trip() {
        // 照 Editor::undo / redo 的真实顺序：弹出的快照 = 改动之前的状态，压入重做栈的 = 当前状态
        let mut h = History::default();
        h.push_break(snap("a", None, 0));
        h.push_break(snap("ab", None, 0));
        assert!(!h.can_redo());
        assert_eq!(h.pop_undo().unwrap().text, "ab");
        h.push_redo(snap("abc", None, 0));
        assert!(h.can_redo());
        assert_eq!(h.pop_redo().unwrap().text, "abc");
        assert!(!h.can_redo());
        // 最早的那一步还在
        assert_eq!(h.pop_undo().unwrap().text, "a");
        assert!(!h.can_undo());
        // 新改动会清空重做栈
        h.push_redo(snap("x", None, 0));
        h.push_break(snap("abd", None, 0));
        assert!(!h.can_redo());
        assert_eq!(h.undo.len(), 1);
    }
    #[test]
    fn full_source_text_and_offsets() {
        let text = "---\ntitle: x\n---\n\n```rust\nfn main() {}\n```\n\n$$\na = b\n$$\n\n| a | b |\n| - | - |\n| 1 | 2 |\n";
        let doc = Document::from_text(text.to_owned(), None);
        let by_kind = |k: &BlockKind| doc.blocks.iter().find(|b| std::mem::discriminant(&b.kind) == std::mem::discriminant(k)).cloned();
        let fm = by_kind(&BlockKind::FrontMatter).unwrap();
        assert!(full_source(&fm.kind));
        assert_eq!(edit_text(&doc, &fm), "---\ntitle: x\n---");
        assert_eq!(full_offset(&fm, &doc.text), "---\n".chars().count());
        let code = by_kind(&BlockKind::CodeBlock { lang: String::new(), fence: None, closed: false }).unwrap();
        assert!(full_source(&code.kind));
        assert_eq!(edit_text(&doc, &code), "```rust\nfn main() {}\n```");
        assert_eq!(full_offset(&code, &doc.text), "```rust\n".chars().count());
        let math = by_kind(&BlockKind::MathBlock { inline: false, closed: false }).unwrap();
        assert_eq!(edit_text(&doc, &math), "$$\na = b\n$$");
        assert_eq!(full_offset(&math, &doc.text), "$$\n".chars().count());
        // 表格不是整块源码类：编辑文本就是正文
        let table = by_kind(&BlockKind::Table).unwrap();
        assert!(!full_source(&table.kind));
        assert_eq!(edit_text(&doc, &table), "| a | b |\n| - | - |\n| 1 | 2 |");
        assert_eq!(full_offset(&table, &doc.text), 0);
        // 光标换算：完整源码里正文第 3 个字符 = 源码里“围栏一行 + 3”
        assert_eq!(edit_index(&doc, &code, 3), full_offset(&code, &doc.text) + 3);
        assert_eq!(byte_of(&doc, &code, full_offset(&code, &doc.text) + 3), text.find("fn main").unwrap() + 3);
    }

    struct Fixture {
        palette: EditorPalette,
        typography: Typography,
        images: ImageStore,
        search: Search,
    }

    fn fixture() -> Fixture {
        Fixture {
            palette: EditorPalette::light(),
            typography: Typography::new(16.0),
            images: ImageStore::new(),
            search: Search { pattern: String::new(), case_sensitive: false, hits: Vec::new(), current: None },
        }
    }

    /// 跑一帧编辑器（所见即所得模式）。
    fn frame(ctx: &Context, editor: &mut Editor, doc: &mut Document, f: &mut Fixture, events: Vec<Event>, time: f64) {
        frame_in(ctx, editor, doc, f, events, time, false)
    }

    /// 跑一帧编辑器，模式由 `source_mode` 指定。
    fn frame_in(
        ctx: &Context,
        editor: &mut Editor,
        doc: &mut Document,
        f: &mut Fixture,
        events: Vec<Event>,
        time: f64,
        source_mode: bool,
    ) {
        let mut env = EditorEnv {
            palette: &f.palette,
            typography: &f.typography,
            images: &mut f.images,
            search: &f.search,
            source_mode,
            dir: None,
            stamp: "",
            image_dir_name: "images",
            max_width: None,
        };
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let _ = editor.show_ui(&ctx, input, doc, &mut env);
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    const NONE: Modifiers = Modifiers::NONE;
    const CTRL: Modifiers = Modifiers::CTRL;
    const SHIFT: Modifiers = Modifiers::SHIFT;

    /// (块下标, 块内光标)；没有焦点时为 None
    fn pos(editor: &Editor, doc: &Document) -> Option<(usize, usize)> {
        editor.focus.and_then(|(id, caret)| doc.block_index(id).map(|i| (i, caret)))
    }

    #[test]
    fn typing_and_enter_build_a_document() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("t1");
        let mut doc = Document::new_untitled();
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("hello".into())], 0.1);
        assert_eq!(doc.text, "hello");
        // 段末回车：下面多一个空行，焦点在新行上
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::Enter, NONE)], 0.2);
        assert_eq!(doc.text, "hello\n");
        // 在新行里打字：是新的一段
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("world".into())], 0.3);
        assert_eq!(doc.text, "hello\n\nworld");
        assert_eq!(editor.caret_byte(&doc), doc.text.len());
        assert_eq!(editor.caret_line_col(&doc), (3, 6));
    }

    #[test]
    fn backspace_joins_blocks_and_undo_restores() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("t2");
        let mut doc = Document::new_untitled();
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("ab".into())], 0.1);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::Enter, NONE)], 0.2);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("cd".into())], 0.3);
        assert_eq!(doc.text, "ab\n\ncd");
        // 回到这一行的开头（块内移动由编辑框自己处理）
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::Home, NONE)], 0.35);
        assert_eq!(pos(&editor, &doc), Some((2, 0)));
        // 块首退格：先删掉中间的空行（软换行还在，光标停在它后面）
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::Backspace, NONE)], 0.5);
        assert_eq!(doc.text, "ab\ncd");
        assert_eq!(pos(&editor, &doc), Some((0, 3)));
        // 再按一次：删掉软换行，两段合并
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::Backspace, NONE)], 0.6);
        assert_eq!(doc.text, "abcd");
        assert_eq!(editor.caret_byte(&doc), 2);
        // 每次退格各是一步：撤销、重做逐个状态走
        assert!(editor.undo(&ctx, &mut doc));
        assert_eq!(doc.text, "ab\ncd");
        assert!(editor.undo(&ctx, &mut doc));
        assert_eq!(doc.text, "ab\n\ncd");
        assert!(editor.redo(&ctx, &mut doc));
        assert_eq!(doc.text, "ab\ncd");
        assert!(editor.redo(&ctx, &mut doc));
        assert_eq!(doc.text, "abcd");
    }

    #[test]
    fn typing_a_list_marker_turns_the_paragraph_into_an_item() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("t3");
        let mut doc = Document::new_untitled();
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("- ".into())], 0.1);
        assert_eq!(doc.text, "- ");
        assert!(matches!(doc.blocks[0].kind, BlockKind::ListItem { .. }));
        // 编辑文本里已经没有 "- " 了，光标应在第 0 个字符
        assert_eq!(editor.focus, Some((doc.blocks[0].id, 0)));
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("item".into())], 0.2);
        assert_eq!(doc.text, "- item");
    }

    #[test]
    fn events_bundled_in_one_frame_keep_their_order() {
        // 卡顿的时候，一帧里可能同时到达“打字、回车、再打字”。编辑框会一次性吃掉所有文字，
        // 编辑器要把回车之后的输入挪到下一帧，否则顺序会乱。
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("t6");
        let mut doc = Document::new_untitled();
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        frame(
            &ctx,
            &mut editor,
            &mut doc,
            &mut f,
            vec![Event::Text("ab".into()), key(Key::Enter, NONE), Event::Text("cd".into())],
            0.1,
        );
        assert_eq!(doc.text, "ab\n");
        // 挪到下一帧的输入落在新段落里
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.2);
        assert_eq!(doc.text, "ab\n\ncd");
        assert_eq!(pos(&editor, &doc), Some((2, 2)));
    }

    #[test]
    fn keys_after_text_in_the_same_frame_wait_for_the_new_caret() {
        // 一帧里先打字再按方向键：按旧光标的位置判断会以为还在块尾，把光标挪到下一个块
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("t7");
        let mut doc = Document::from_text("ab\n\ncd".to_owned(), None);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.1);
        for t in [0.2, 0.3] {
            frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowRight, NONE)], t);
        }
        assert_eq!(pos(&editor, &doc), Some((0, 2)));
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("X".into()), key(Key::ArrowRight, NONE)], 0.4);
        // 这一帧只处理了打字，右方向键挪到了下一帧：打完字光标还在本块
        assert_eq!(doc.text, "abX\n\ncd");
        assert_eq!(pos(&editor, &doc), Some((0, 3)));
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.5);
        assert_eq!(pos(&editor, &doc), Some((1, 0)));
    }

    #[test]
    fn keys_during_ime_composition_do_not_merge_blocks() {
        // 光标在第二段开头。退格键和输入法事件同一帧到达（用户在删拼音）：
        // 那是在操作候选窗，不该把段落合并了
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("t8");
        let mut doc = Document::from_text("a\n\nb".to_owned(), None);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.1);
        // 走到第二段开头：先到文末再左移
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::End, CTRL)], 0.2);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowLeft, NONE)], 0.3);
        assert_eq!(pos(&editor, &doc), Some((2, 0)));
        let preedit = Event::Ime(ImeEvent::Preedit { text: String::new(), active_range_chars: None });
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::Backspace, NONE), preedit], 0.4);
        assert_eq!(doc.text, "a\n\nb");
        assert_eq!(pos(&editor, &doc), Some((2, 0)));
    }

    #[test]
    fn arrow_keys_move_between_blocks() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("t4");
        let mut doc = Document::from_text("one\n\ntwo\n\nthree".to_owned(), None);
        // 第一帧建立焦点（文首），第二帧起才有可用的几何信息
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.1);
        assert_eq!(pos(&editor, &doc), Some((0, 0)));
        // 段内右移两次到第 2 个字符，第三次到段尾
        for t in [0.2, 0.3] {
            frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowRight, NONE)], t);
        }
        assert_eq!(pos(&editor, &doc), Some((0, 2)));
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowRight, NONE)], 0.4);
        assert_eq!(pos(&editor, &doc), Some((0, 3)));
        // 段尾再按右：跨到下面的空行；空行上再按：到第二个段落
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowRight, NONE)], 0.5);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowRight, NONE)], 0.6);
        assert_eq!(pos(&editor, &doc), Some((2, 0)));
        // 下：空行；再下：第三个段落
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowDown, NONE)], 0.7);
        assert_eq!(pos(&editor, &doc), Some((3, 0)));
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowDown, NONE)], 0.8);
        assert_eq!(pos(&editor, &doc), Some((4, 0)));
        // 上、上：经过空行回到第二个段落（经过空行时横坐标归零）
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowUp, NONE)], 0.9);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowUp, NONE)], 1.0);
        assert_eq!(pos(&editor, &doc), Some((2, 0)));
        // 左：回到空行
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowLeft, NONE)], 1.1);
        assert_eq!(pos(&editor, &doc), Some((1, 0)));
    }

    #[test]
    fn arrow_down_between_list_items_keeps_the_column() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("t4b");
        let mut doc = Document::from_text("- one\n- two".to_owned(), None);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.1);
        for t in [0.2, 0.3] {
            frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowRight, NONE)], t);
        }
        assert_eq!(pos(&editor, &doc), Some((0, 2)));
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowDown, NONE)], 0.4);
        assert_eq!(pos(&editor, &doc), Some((1, 2)));
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowUp, NONE)], 0.5);
        assert_eq!(pos(&editor, &doc), Some((0, 2)));
    }
    #[test]
    fn click_focuses_the_block_under_the_pointer() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("t5");
        let mut doc = Document::from_text("first\n\nsecond".to_owned(), None);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.1);
        // 找到第二段在屏幕上的位置，点它的中间
        let target = doc.blocks[2].id;
        let geom = editor.geom.get(&target).cloned().expect("geometry for second paragraph");
        let point = pos2(geom.rect.left() + 20.0, geom.rect.center().y);
        let events = vec![
            Event::PointerMoved(point),
            Event::PointerButton { pos: point, button: egui::PointerButton::Primary, pressed: true, modifiers: NONE },
            Event::PointerButton { pos: point, button: egui::PointerButton::Primary, pressed: false, modifiers: NONE },
        ];
        frame(&ctx, &mut editor, &mut doc, &mut f, events, 0.2);
        assert_eq!(pos(&editor, &doc).map(|p| p.0), Some(2));
        assert_eq!(ctx.memory(|m| m.focused()), Some(editor.text_id()));
        // 点完直接打字，落在第二段里
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("X".into())], 0.3);
        assert!(doc.text.starts_with("first\n\n"), "unexpected: {:?}", doc.text);
        assert!(doc.text.contains('X'), "typed text missing: {:?}", doc.text);
    }

    /// 源码模式下跑一帧
    fn src_frame(ctx: &Context, editor: &mut Editor, doc: &mut Document, f: &mut Fixture, events: Vec<Event>, time: f64) {
        frame_in(ctx, editor, doc, f, events, time, true)
    }

    #[test]
    fn source_mode_types_and_undo_merges_a_burst() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("s1");
        let mut doc = Document::from_text("ab\ncd".to_owned(), None);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        editor.set_source_mode(&ctx, &doc, true);
        src_frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.1);
        assert_eq!(ctx.memory(|m| m.focused()), Some(editor.source.id()));
        // 连续输入合并成一步撤销
        src_frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("x".into())], 0.2);
        src_frame(&ctx, &mut editor, &mut doc, &mut f, vec![Event::Text("y".into())], 0.3);
        assert_eq!(doc.text, "xyab\ncd");
        assert_eq!(editor.source.caret_byte(), 2);
        src_frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::Z, CTRL)], 0.4);
        assert_eq!(doc.text, "ab\ncd", "a typing burst should undo as one step");
        src_frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::Z, CTRL)], 0.45);
        assert_eq!(doc.text, "ab\ncd", "nothing left to undo");
        src_frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::Y, CTRL)], 0.5);
        assert_eq!(doc.text, "xyab\ncd");
        assert_eq!(editor.source.caret_byte(), 2, "redo puts the caret back where it was");
    }

    #[test]
    fn source_mode_and_back_keep_the_caret() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("s2");
        let mut doc = Document::from_text("ab\n\ncd".to_owned(), None);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        // 右移两次到第一段末尾
        for t in [0.1, 0.2] {
            frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowRight, NONE)], t);
        }
        assert_eq!(pos(&editor, &doc), Some((0, 2)));
        editor.set_source_mode(&ctx, &doc, true);
        assert_eq!(editor.source.caret_byte(), 2);
        src_frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.3);
        // 源码模式里右移：越过换行符
        src_frame(&ctx, &mut editor, &mut doc, &mut f, vec![key(Key::ArrowRight, NONE)], 0.4);
        assert_eq!(editor.source.caret_byte(), 3);
        // 切回来：光标落在第二段开头，焦点回到块编辑框
        editor.set_source_mode(&ctx, &doc, false);
        assert_eq!(pos(&editor, &doc), Some((1, 0)));
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.5);
        assert_eq!(pos(&editor, &doc), Some((1, 0)));
        assert_eq!(ctx.memory(|m| m.focused()), Some(editor.text_id()));
    }

    #[test]
    fn select_bytes_selects_inside_one_block() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("s3");
        let mut doc = Document::from_text("hello world".to_owned(), None);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        editor.select_bytes(&ctx, &doc, 6, 11);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.1);
        assert_eq!(pos(&editor, &doc), Some((0, 11)));
        assert_eq!(editor.selection, Some(6..11));
        // 跨块的选区选不了：只把光标挪过去
        let mut doc2 = Document::from_text("ab\n\ncd".to_owned(), None);
        let mut editor2 = Editor::new("s3b");
        frame(&ctx, &mut editor2, &mut doc2, &mut f, vec![], 0.0);
        editor2.select_bytes(&ctx, &doc2, 1, 5);
        frame(&ctx, &mut editor2, &mut doc2, &mut f, vec![], 0.1);
        assert_eq!(pos(&editor2, &doc2), Some((0, 1)));
        assert_eq!(editor2.selection, None);
    }

    #[test]
    fn replace_text_is_one_undo_step() {
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("s4");
        let mut doc = Document::from_text("a b a".to_owned(), None);
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.0);
        editor.replace_text(&ctx, &mut doc, "c b c".to_owned(), 0);
        assert_eq!(doc.text, "c b c");
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], 0.1);
        editor.undo(&ctx, &mut doc);
        assert_eq!(doc.text, "a b a");
        editor.redo(&ctx, &mut doc);
        assert_eq!(doc.text, "c b c");
    }

    #[test]
    fn source_job_covers_every_byte_and_tints_markers() {
        let f = fixture();
        let look = Look::new(&f.palette, &f.typography);
        let text = "# 标题\n\n- [x] 事项\n\n```rust\nfn main() {}\n```\n\n| a | b |\n| - | - |\n\n> 引用\n";
        let mut cache = std::collections::HashMap::new();
        let job = source::build_job(text, &look, &mut cache);
        assert_eq!(job.text, text);
        // 分段从 0 开始首尾相接，盖住全文
        let mut next = 0usize;
        for sec in &job.sections {
            assert_eq!(sec.byte_range.start.0, next, "gap at byte {}", next);
            assert!(sec.byte_range.end.0 > sec.byte_range.start.0, "empty section at byte {}", next);
            next = sec.byte_range.end.0;

        }
        assert_eq!(next, text.len());
        let color_at = |byte: usize| {
            job.sections
                .iter()
                .find(|s| s.byte_range.start.0 <= byte && byte < s.byte_range.end.0)
                .map(|s| s.format.color)
                .unwrap_or_default()
        };
        assert_eq!(color_at(0), f.palette.src_marker, "heading marker");
        assert_ne!(color_at(3), f.palette.src_marker, "heading text");
        assert_eq!(color_at(text.find("- [x] ").unwrap() + 2), f.palette.src_marker, "task box");
        assert_eq!(color_at(text.find("| - |").unwrap() + 4), f.palette.src_marker, "table pipe");
        assert_eq!(color_at(text.find("fn main").unwrap()), f.palette.src_keyword, "keyword");
        assert_eq!(color_at(text.find("> 引用").unwrap()), f.palette.src_marker, "quote marker");
        assert_ne!(color_at(text.find("引用").unwrap()), f.palette.src_marker, "quote text");
        // 第二次调用全部命中缓存
        let before = cache.len();
        let again = source::build_job(text, &look, &mut cache);
        assert_eq!(cache.len(), before);
        assert_eq!(again.sections.len(), job.sections.len());
    }

    #[test]
    fn typing_like_a_person_into_the_sample_document_never_crashes() {
        // 真实使用：打开示例文档，从文首开始随便敲（字母、回车、三引号、代码块、Tab、退格、引用、列表）。
        // 曾经在这里崩溃：某个块的 span 落在了多字节字符中间，取文本切片时越界。
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("typing-sample");
        let mut doc = Document::from_text(include_str!("../sample.md").to_owned(), None);
        let mut t = 0.0;
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], t);
        t += 0.1;
        let steps: Vec<Event> = vec![
            Event::Text("abc".into()),
            key(Key::Enter, NONE),
            Event::Text("\"\"\"".into()),
            key(Key::Enter, NONE),
            Event::Text("```rust".into()),
            key(Key::Enter, NONE),
            Event::Text("fn main() {}".into()),
            key(Key::Enter, NONE),
            Event::Text("```".into()),
            key(Key::Enter, NONE),
            Event::Text("x = 1".into()),
            key(Key::Tab, NONE),
            Event::Text("y".into()),
            key(Key::Backspace, NONE),
            key(Key::Backspace, NONE),
            key(Key::Enter, NONE),
            Event::Text("> quote".into()),
            key(Key::Enter, NONE),
            Event::Text("- item".into()),
            key(Key::Enter, NONE),
            key(Key::Enter, NONE),
            Event::Text("end".into()),
        ];
        for (i, event) in steps.into_iter().enumerate() {
            frame(&ctx, &mut editor, &mut doc, &mut f, vec![event], t);
            t += 0.1;
            for b in &doc.blocks {
                assert!(
                    doc.text.is_char_boundary(b.span.start) && doc.text.is_char_boundary(b.span.end),
                    "step {i}: {:?} span {:?} 不在字符边界上（正文 {} 字节）",
                    b.kind,
                    b.span,
                    doc.text.len()
                );
            }
        }
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], t);
    }
    #[test]
    fn typing_keeps_the_rest_of_the_document_on_screen() {
        // 曾经为了躲开“过期的块位置”，正文一改就停笔：光标后面的内容会缺一帧，看起来就是闪屏。
        // 现在同一帧里换成新的块列表接着画，每个块都有自己的位置信息。
        let ctx = Context::default();
        let mut f = fixture();
        let mut editor = Editor::new("flicker-sample");
        let sample = include_str!("../sample.md");
        let mut doc = Document::from_text(sample.to_owned(), None);
        let mut t = 0.0;
        frame(&ctx, &mut editor, &mut doc, &mut f, vec![], t);
        assert_eq!(editor.geom.len(), doc.blocks.len(), "静止的时候每个块都应该画出来");
        let first = sample.lines().next().unwrap_or_default().to_owned();
        let steps = [
            Event::Text("a".into()),
            key(Key::Backspace, NONE),
            Event::Text("中".into()),
            key(Key::Backspace, NONE),
        ];
        let version = doc.version;
        for (i, event) in steps.into_iter().enumerate() {
            t += 0.1;
            frame(&ctx, &mut editor, &mut doc, &mut f, vec![event], t);
            assert_eq!(editor.geom.len(), doc.blocks.len(), "第 {i} 步：有块没画出来");
            t += 0.1;
            frame(&ctx, &mut editor, &mut doc, &mut f, vec![], t);
            assert_eq!(editor.geom.len(), doc.blocks.len(), "第 {i} 步之后的空帧：有块没画出来");
        }
        assert!(doc.version > version, "这几步下来正文应该被改过");
        assert_eq!(doc.text.lines().next(), Some(first.as_str()), "删回去之后第一行应该和原来一样");
    }

    /// 固定种子的随机数（xorshift64）。种子写死，失败可以原样重现。
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
            &items[self.below(items.len())]
        }
    }

    /// 一行文字描述这帧的事件，排查猴子测试的失败时用。
    fn describe(events: &[Event]) -> String {
        let mut parts: Vec<String> = Vec::new();
        for e in events {
            let text = match e {
                Event::Text(s) => format!("输入 {s:?}"),
                Event::Paste(s) => format!("粘贴 {s:?}"),
                Event::Key { key, modifiers, .. } => {
                    let m = if modifiers.is_none() { String::new() } else { format!("{modifiers:?}+") };
                    format!("按键 {m}{key:?}")
                }
                Event::PointerButton { pressed, modifiers, .. } => {
                    format!("鼠标{}{modifiers:?}", if *pressed { "按下" } else { "松开" })
                }
                Event::PointerMoved(p) => format!("鼠标移动({},{})", p.x as i32, p.y as i32),
                Event::MouseWheel { delta, .. } => format!("滚动 {}", delta.y as i32),
                Event::Ime(ime) => format!("输入法 {ime:?}"),
                other => format!("{other:?}"),
            };
            parts.push(text);
        }
        if parts.is_empty() {
            return String::from("（空帧）");
        }
        parts.join(" + ")
    }

    /// 猴子测试每一步之后都要成立的事。失败时先把最近几步打出来。
    fn check_monkey(editor: &Editor, doc: &Document, step: usize, trace: &[String]) {
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check_document(editor, doc, step)));
        if let Err(payload) = ok {
            eprintln!("--- 出错前最近几步 ---");
            for line in trace {
                eprintln!("{line}");
            }
            let n = doc.text.len();
            let mut s = n.saturating_sub(500);
            while s < n && !doc.text.is_char_boundary(s) {
                s += 1;
            }
            eprintln!("--- 聚焦 {:?}，正文末尾 {:?}", editor.focus, &doc.text[s..n]);
            for b in doc.blocks.iter().rev().take(12).rev() {
                let kind: String = format!("{:?}", b.kind).chars().take(30).collect();
                eprintln!("    {:?} {} @{:?}", b.id, kind, b.span.start..b.span.end);
            }
            std::panic::resume_unwind(payload);
        }
    }

    fn check_document(editor: &Editor, doc: &Document, step: usize) {
        let mut prev_end = 0usize;
        for b in &doc.blocks {
            assert!(
                b.span.end <= doc.text.len() && doc.text.is_char_boundary(b.span.start) && doc.text.is_char_boundary(b.span.end),
                "step {step}: {:?} span {:?} 越界或落在字符中间（正文 {} 字节）",
                b.kind,
                b.span,
                doc.text.len()
            );
            assert!(b.span.start >= prev_end, "step {step}: {:?} span {:?} 没有按顺序排列（上一块到 {prev_end}）", b.kind, b.span);
            prev_end = b.span.end;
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
        if let Some((id, caret)) = editor.focus {
            let b = doc.block(id).unwrap_or_else(|| panic!("step {step}: 聚焦的块 {id:?} 已经不存在了"));
            let len = edit_text(doc, b).chars().count();
            assert!(caret <= len, "step {step}: 光标在第 {caret} 个字符，但这一块只有 {len} 个（{:?}）", b.kind);
        }
    }

    /// 在一个可见的块上点一下。没有可点的块就返回空帧的事件。
    fn click_somewhere(editor: &Editor, doc: &Document, rng: &mut Rng) -> Vec<Event> {
        let mut spots: Vec<Pos2> = Vec::new();
        for b in &doc.blocks {
            if let Some(g) = editor.geom.get(&b.id) {
                let r = g.rect;
                if r.left() > 8.0 && r.right() < 892.0 && r.top() > 8.0 && r.bottom() < 592.0 && r.height() > 4.0 {
                    spots.push(pos2(r.left() + 6.0 + rng.below((r.width() - 12.0).max(1.0) as usize) as f32, r.center().y));
                }
            }
        }
        if spots.is_empty() {
            return Vec::new();
        }
        let point = *rng.pick(&spots);
        let alt = if rng.below(4) == 0 { Modifiers::ALT } else { NONE };
        vec![
            Event::PointerMoved(point),
            Event::PointerButton { pos: point, button: egui::PointerButton::Primary, pressed: true, modifiers: alt },
            Event::PointerButton { pos: point, button: egui::PointerButton::Primary, pressed: false, modifiers: alt },
        ]
    }

    #[test]
    fn random_keys_and_clicks_never_break_the_document() {
        // 猴子测试：照着真人使用的方式随机敲——打字（英文、汉字、Markdown 标记）、回车、退格、删除、
        // 方向键、Home/End、Tab 缩进、撤销重做、各种 Ctrl 快捷键、粘贴、输入法组字、鼠标点击和滚动——
        // 每一步之后检查：没有 panic、所有块的位置都落在字符边界上并按顺序排列、光标在它所在的块里。
        // 种子固定，失败可以原样重现。
        let ctx = Context::default();
        let mut f = fixture();
        let chars = ["a", "b", "Z", "0", " ", "中", "文", "`", "*", "-", "#", ">", "|", "~", "_", "[", "]", "(", ")", "!", "/", ":", "。", "\t"];
        let plain = [
            Key::Enter, Key::Backspace, Key::Delete, Key::Tab, Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::Home, Key::End,
            Key::PageUp, Key::PageDown, Key::Escape,
        ];
        let shortcuts = [
            (CTRL, Key::Z),
            (CTRL, Key::Y),
            (CTRL | SHIFT, Key::Z),
            (CTRL, Key::B),
            (CTRL, Key::I),
            (CTRL, Key::E),
            (CTRL | SHIFT, Key::X),
            (CTRL, Key::K),
            (CTRL, Key::Num0),
            (CTRL, Key::Num1),
            (CTRL, Key::Num2),
            (CTRL, Key::Num3),
            (CTRL | SHIFT, Key::Q),
            (CTRL, Key::OpenBracket),
            (CTRL, Key::CloseBracket),
            (CTRL | SHIFT, Key::K),
            (CTRL | SHIFT, Key::M),
            (CTRL, Key::T),
            (CTRL | SHIFT, Key::T),
            (CTRL | SHIFT, Key::H),
            (CTRL, Key::Home),
            (CTRL, Key::End),
        ];
        let pastes = ["粘贴的一段文字", "line1\nline2\n", "- 列表项\n- 第二项\n", "```\ncode\n```\n", "| a | b |\n| - | - |\n| 1 | 2 |\n", "1. 一\n2. 二\n"];
        let syllables = ["ni", "hao", "zhong", "wen", "dui", "cuo", "biao", "ge"];
        let commits = ["你好", "中文", "对", "错", "表格", "文件"];
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut t = 1.0;
        let mut step = 0usize;
        for round in 0..5 {
            let mut editor = Editor::new("monkey");
            let mut doc = Document::from_text(include_str!("../sample.md").to_owned(), None);
            frame(&ctx, &mut editor, &mut doc, &mut f, vec![], t);
            t += 0.1;
            frame(&ctx, &mut editor, &mut doc, &mut f, vec![], t);
            t += 0.1;
            let mut ime_frames: Vec<Vec<Event>> = Vec::new();
            let mut trace: Vec<String> = Vec::new();
            for _ in 0..600 {
                let events: Vec<Event> = if let Some(frame_events) = ime_frames.first().cloned() {
                    // 输入法正在组字：这一帧的事件已经排好队了
                    ime_frames.remove(0);
                    frame_events
                } else if rng.below(100) < 12 {
                    // 输入法：拼音一个音节一个音节地长，中间夹几个按键，最后上屏（偶尔按 Esc 取消）
                    let mut preedit = String::new();
                    for _ in 0..1 + rng.below(4) {
                        preedit.push_str(rng.pick(&syllables));
                        let mut frame_events = vec![Event::Ime(ImeEvent::Preedit { text: preedit.clone(), active_range_chars: None })];
                        if rng.below(10) < 4 {
                            frame_events.push(key(*rng.pick(&[Key::Enter, Key::ArrowLeft, Key::ArrowRight, Key::Escape, Key::Backspace]), NONE));
                        }
                        ime_frames.push(frame_events);
                    }
                    if rng.below(10) == 0 {
                        ime_frames.push(vec![Event::Ime(ImeEvent::Preedit { text: String::new(), active_range_chars: None })]);
                    } else {
                        ime_frames.push(vec![Event::Ime(ImeEvent::Commit(rng.pick(&commits).to_string()))]);
                    }
                    ime_frames.remove(0)
                } else {
                    match rng.below(100) {
                        0..=29 => vec![Event::Text(rng.pick(&chars).to_string())],
                        30..=49 => {
                            let m = if rng.below(10) < 2 { SHIFT } else { NONE };
                            vec![key(*rng.pick(&plain), m)]
                        }
                        50..=64 => {
                            let (m, k) = *rng.pick(&shortcuts);
                            vec![key(k, m)]
                        }
                        65..=68 => vec![Event::Paste(rng.pick(&pastes).to_string())],
                        69..=73 => click_somewhere(&editor, &doc, &mut rng),
                        74..=76 => {
                            let dy = if rng.below(2) == 0 { 160.0 } else { -160.0 };
                            vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, dy), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: NONE }]
                        }
                        77..=80 => {
                            // 卡顿的时候一帧里会挤进来好几个输入
                            let mut bundled = vec![Event::Text(rng.pick(&chars).to_string())];
                            for _ in 0..1 + rng.below(2) {
                                bundled.push(if rng.below(2) == 0 { key(Key::Enter, NONE) } else { key(Key::Backspace, NONE) });
                            }
                            bundled
                        }
                        _ => Vec::new(),
                    }
                };
                if !ime_frames.is_empty() && rng.below(100) < 3 {
                    // 组字的时候偶尔点一下别处
                    ime_frames.insert(0, click_somewhere(&editor, &doc, &mut rng));
                }
                let described = describe(&events);
                let version_before = doc.version;
                let blocks_before = doc.blocks.len();
                frame(&ctx, &mut editor, &mut doc, &mut f, events, t);
                t += 0.1;
                step += 1;
                // 留住最近 14 步：出错时打印出来，才知道是哪种操作捅的娄子
                let kind_after = match editor.focus.and_then(|(id, _)| doc.block(id)) {
                    Some(b) => format!("{:?} @{:?}", b.kind, b.span.start..b.span.end),
                    None => String::from("（焦点所在的块不存在）"),
                };
                trace.push(format!(
                    "step {step}: {described}  改动 {} 次，块 {} -> {}，焦点 {:?} {}",
                    doc.version - version_before,
                    blocks_before,
                    doc.blocks.len(),
                    editor.focus,
                    kind_after
                ));
                if trace.len() > 14 {
                    trace.remove(0);
                }
                check_monkey(&editor, &doc, step, &trace);
            }
            eprintln!("monkey: 第 {round} 轮结束，共 {step} 步，文档 {} 字节、{} 个块", doc.text.len(), doc.blocks.len());
        }
    }
}
