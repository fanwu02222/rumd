//! 源码模式：带行号的等宽编辑框，直接编辑全文。
//!
//! 结构标记（井号、列表符、引用符、竖线、围栏）淡化显示，围栏里的代码照常高亮。
//! 每一行的着色结果按内容缓存，改动时只需要重新处理变化的行。

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use egui::text::{ByteIndex, CCursor, CCursorRange, LayoutJob, LayoutSection};
use egui::{
    Align2, Color32, Context, Frame, Galley, Id, Rect, ScrollArea, Sense, TextBuffer, TextEdit, TextFormat, Ui,
    pos2, vec2,
};

use crate::block::{self, BlockId, BlockKind};
use crate::code_highlight::{self, Kind};
use crate::document::Document;
use crate::inline;
use crate::textutil;
use crate::theme::EditorPalette;

use super::{EditKind, History, Look, Snapshot, is_fence_line};

/// 源码模式下的编辑都算在这个“块”名下，用来合并连续输入。
const SOURCE_BLOCK: BlockId = BlockId(0);
/// 着色缓存最多留这么多行，超了整体清空。
const CACHE_LINES: usize = 4096;

// 行的类别：决定怎么着色，也是缓存键的一部分。
const PLAIN: u8 = 0;
const HEADING: u8 = 1;
const ITEM: u8 = 2;
const QUOTE: u8 = 3;
const CODE: u8 = 4;
const FENCE: u8 = 5;
const MATH: u8 = 6;
const META: u8 = 7;
const TABLE: u8 = 8;
const RULE: u8 = 9;
const HTML: u8 = 10;

pub struct SourceEditor {
    salt: &'static str,
    /// 上一帧的光标（全文字节位置）和它所在的行
    caret: usize,
    cursor_row: usize,
    /// 上一帧文字排出来的宽度：决定横向能滚多远、当前行高亮画多长
    text_width: f32,
    line_cache: HashMap<u64, Arc<Vec<LayoutSection>>>,
}

impl SourceEditor {
    pub fn new(salt: &'static str) -> Self {
        SourceEditor {
            salt,
            caret: 0,
            cursor_row: 0,
            text_width: 0.0,
            line_cache: HashMap::new(),
        }
    }

    pub fn id(&self) -> Id {
        Id::unique((self.salt, "source"))
    }

    pub fn caret_byte(&self) -> usize {
        self.caret
    }

    /// 主题或字体变了：丢掉着色缓存。
    pub fn invalidate(&mut self) {
        self.line_cache.clear();
    }

    /// 把光标放到全文 `byte` 处并让源码编辑框获得焦点；给了 `end` 就选中这一段。
    pub fn focus_at(&mut self, ctx: &Context, text: &str, byte: usize, end: Option<usize>) {
        let at = |b: usize| textutil::byte_to_char(text, textutil::clamp_boundary(text, b));
        let range = match end {
            Some(end) => CCursorRange::two(CCursor::new(at(byte)), CCursor::new(at(end))),
            None => CCursorRange::one(CCursor::new(at(byte))),
        };
        let mut state = TextEdit::load_state(ctx, self.id()).unwrap_or_default();
        state.cursor.set_char_range(Some(range));
        TextEdit::store_state(ctx, self.id(), state);
        self.caret = textutil::clamp_boundary(text, byte);
        ctx.memory_mut(|m| m.request_focus(self.id()));
    }

    /// 画源码模式。编辑框里的改动直接写回全文，撤销走文档历史。
    pub fn show(&mut self, ui: &mut Ui, doc: &mut Document, history: &mut History, look: &Look<'_>) {
        let ctx = ui.ctx().clone();
        let line_h = look.metrics.code_line;
        let font = look.typography.code_font();
        let palette = look.palette;
        let id = self.id();
        let lines = textutil::line_spans(&doc.text).len().max(1);
        let gutter_w = lines.to_string().len() as f32 * font.size * 0.62 + 20.0;

        ScrollArea::vertical()
            .id_salt((self.salt, "source-v"))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    self.gutter(ui, lines, line_h, gutter_w, font, palette);
                    ScrollArea::horizontal()
                        .id_salt((self.salt, "source-h"))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            // 借出要用到的字段，其余的留给编辑框之后的提交逻辑
                            let Self { line_cache, text_width, caret, cursor_row, .. } = self;
                            let top = ui.cursor().top();
                            let view_w = ui.available_width();
                            // 当前行高亮：用的是上一帧的光标行
                            let hl_w = text_width.max(view_w).max(gutter_w);
                            let hl = Rect::from_min_size(pos2(ui.cursor().left(), top + *cursor_row as f32 * line_h), vec2(hl_w, line_h));
                            ui.painter().rect_filled(hl, 0.0, palette.focus_bg);

                            let mut text = doc.text.clone();
                            // 闭包是 move 的，外面还要读它写下的宽度，所以共享所有权（Rc）+ 内部可变（Cell）；
                            // 不用“先放个 None 再被闭包改写”是因为那个初值永远读不到，编译器会报死值
                            let laid_out = std::rc::Rc::new(std::cell::Cell::new(None::<f32>));
                            let laid_out_in = std::rc::Rc::clone(&laid_out);
                            let look = *look;
                            let mut layouter = move |ui: &Ui, buf: &dyn TextBuffer, _wrap_width: f32| -> Arc<Galley> {
                                let job = build_job(buf.as_str(), &look, line_cache);
                                let galley = ui.fonts_mut(|f| f.layout_job(job));
                                laid_out_in.set(Some(galley.size().x));
                                galley
                            };
                            let output =
                                TextEdit::multiline(&mut text).id(id).frame(Frame::NONE).desired_width(f32::INFINITY).desired_rows(1).lock_focus(true).layouter(&mut layouter).show(ui);
                            if let Some(w) = laid_out.get() {
                                *text_width = w;
                            }
                            ui.set_min_width(text_width.max(view_w) + 24.0);

                            // 写回全文：连续输入合并成一步撤销
                            let now = ctx.input(|i| i.time);
                            let before = doc.text.len();
                            if output.response.changed() && text != doc.text {
                                let kind = if text.len() > before {
                                    EditKind::Type
                                } else if text.len() < before {
                                    EditKind::Delete
                                } else {
                                    EditKind::Other
                                };
                                let block = Some(SOURCE_BLOCK);
                                if kind != EditKind::Other && history.continues(block, now, before, kind) {
                                    doc.set_text(text);
                                    history.touch(now);
                                } else {
                                    let snap = Snapshot { text: std::mem::replace(&mut doc.text, text), block: None, byte: *caret };
                                    doc.set_text(doc.text.clone());
                                    history.push(snap, block, now, kind);
                                }
                            }
                            if let Some(r) = &output.cursor_range {
                                *caret = textutil::char_to_byte(&doc.text, r.primary.index.0);
                                *cursor_row = output.galley.layout_from_cursor(r.primary).row;
                            }
                        });
                });
            });
    }

    /// 行号栏。它和正文一起滚动，所以第 i 行的行号画在“内容坐标”的第 i 行位置上；
    /// 只画看得见的那几行。
    fn gutter(&self, ui: &mut Ui, lines: usize, line_h: f32, width: f32, font: egui::FontId, palette: &EditorPalette) {
        let (rect, _) = ui.allocate_exact_size(vec2(width, lines as f32 * line_h), Sense::hover());
        let clip = ui.clip_rect();
        let first = ((clip.top() - rect.top()) / line_h).floor().max(0.0) as usize;
        let last = (((clip.bottom() - rect.top()) / line_h).ceil().max(0.0) as usize).min(lines);
        for i in first..last {
            let y = rect.top() + i as f32 * line_h;
            ui.painter().text(pos2(rect.right() - 10.0, y + line_h / 2.0), Align2::RIGHT_CENTER, (i + 1).to_string(), font.clone(), palette.line_number);
        }
    }
}

/// 一行里还没被盖住的部分用默认格式补上。
#[derive(Default)]
struct Segs {
    pos: usize,
    out: Vec<LayoutSection>,
}

impl Segs {
    fn push(&mut self, s: &str, format: &TextFormat) {
        if s.is_empty() {
            return;
        }
        self.out.push(LayoutSection { leading_space: 0.0, wrap_indent: 0.0, byte_range: ByteIndex(self.pos)..ByteIndex(self.pos + s.len()), format: format.clone() });
        self.pos += s.len();
    }

    fn fill(&mut self, rest: &str, format: &TextFormat) {
        if self.pos < rest.len() {
            let tail = &rest[self.pos..];
            self.push(tail, format);
        }
    }
}

fn base_format(look: &Look<'_>) -> TextFormat {
    TextFormat { line_height: Some(look.metrics.code_line), ..TextFormat::simple(look.typography.code_font(), look.palette.block_text) }
}

fn token_color(kind: Kind, palette: &EditorPalette) -> Color32 {
    match kind {
        Kind::Plain => palette.block_text,
        Kind::Comment => palette.src_comment,
        Kind::String => palette.src_string,
        Kind::Number => palette.src_number,
        Kind::Keyword => palette.src_keyword,
    }
}

/// 引用行开头的 “> > ” 有多长（按字节）。
fn quote_prefix(line: &str) -> usize {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    while i < b.len() && b[i] == b'>' {
        i += 1;
        if i < b.len() && b[i] == b' ' {
            i += 1;
        }
    }
    i
}

/// 一行的着色。返回的分段从行首开始连续排布。
fn line_sections(line: &str, tag: u8, prefix: usize, lang: &str, look: &Look<'_>) -> Vec<LayoutSection> {
    let palette = look.palette;
    let base = base_format(look);
    let tint = |c: Color32| TextFormat { color: c, ..base.clone() };
    let mut s = Segs::default();
    let body = line.strip_suffix('\n').unwrap_or(line);
    match tag {
        META => s.push(body, &tint(palette.front_matter)),
        RULE | FENCE => s.push(body, &tint(palette.src_marker)),
        MATH => s.push(body, &tint(palette.src_string)),
        HTML => s.push(body, &tint(palette.src_comment)),
        TABLE => {
            for part in body.split_inclusive('|') {
                let (text, pipe) = part.strip_suffix('|').map_or((part, ""), |t| (t, "|"));
                s.push(text, &base);
                s.push(pipe, &tint(palette.src_marker));
            }
        }
        CODE => code_highlight::tokenize(body, lang, |token, kind| s.push(token, &tint(token_color(kind, palette)))),
        _ => {
            // 正文、标题、列表项、引用：结构标记淡化，其余按行内源码样式显示
            let head = &body[..prefix.min(body.len())];
            s.push(head, &tint(palette.src_marker));
            let rest = &body[s.pos..];
            let style = inline::InlineStyle::new(look.typography.code_font(), palette.block_text, look.metrics.code_line);
            let job = inline::render_source(rest, &style, palette);
            if job.text == rest {
                for sec in job.sections {
                    let piece = rest.get(sec.byte_range.start.0..sec.byte_range.end.0).unwrap_or("");
                    if piece.is_empty() {
                        continue;
                    }
                    s.out.push(LayoutSection { leading_space: sec.leading_space, wrap_indent: sec.wrap_indent, byte_range: ByteIndex(s.pos)..ByteIndex(s.pos + piece.len()), format: sec.format });
                    s.pos += piece.len();
                }
            } else {
                s.push(rest, &base);
            }
        }
    }
    s.fill(line, &base);
    s.out
}

fn line_key(line: &str, tag: u8, prefix: usize, lang: &str) -> u64 {
    let mut h = DefaultHasher::new();
    (tag, prefix).hash(&mut h);
    line.hash(&mut h);
    lang.hash(&mut h);
    h.finish()
}

/// 把全文排成一个不换行的排版任务：逐行着色，结果按行缓存。
pub(super) fn build_job(text: &str, look: &Look<'_>, cache: &mut HashMap<u64, Arc<Vec<LayoutSection>>>) -> LayoutJob {
    if cache.len() > CACHE_LINES {
        cache.clear();
    }
    let blocks = block::split(text);
    let base = base_format(look);
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    job.text = text.to_owned();
    let mut bi = 0usize;
    for line in textutil::line_spans(text) {
        let r = line.range();
        // 行尾的换行符不属于任何块，但也要有着色
        let line_end = r.end + usize::from(text[r.end..].starts_with('\n'));
        // 找到这一行所在的块（空行块是一个空位置）
        while bi < blocks.len() && blocks[bi].span.end <= r.start && blocks[bi].span.start != r.start {
            bi += 1;
        }
        let b = blocks.get(bi).filter(|b| b.span.start <= r.start && r.start <= b.span.end);
        let src = &text[r.start..line_end];
        let body = src.strip_suffix('\n').unwrap_or(src);
        let first = b.is_some_and(|b| b.span.start == r.start);
        let (mut tag, mut prefix, mut lang) = (PLAIN, 0usize, "");
        if let Some(b) = b {
            match &b.kind {
                BlockKind::Heading { .. } if first => {
                    tag = HEADING;
                    prefix = b.content.start - r.start;
                }
                BlockKind::ListItem { .. } if first => {
                    tag = ITEM;
                    prefix = b.content.start - r.start;
                    let rest = &body[prefix.min(body.len())..];
                    if ["[ ] ", "[x] ", "[X] "].iter().any(|m| rest.starts_with(m)) {
                        prefix += 4;
                    }
                }
                BlockKind::Quote => {
                    tag = QUOTE;
                    prefix = quote_prefix(body);
                }
                BlockKind::CodeBlock { lang: l, fence, .. } => {
                    if fence.is_some() && is_fence_line(body) {
                        tag = FENCE;
                    } else {
                        tag = CODE;
                        lang = l;
                    }
                }
                BlockKind::MathBlock { .. } => tag = if is_fence_line(body) { FENCE } else { MATH },
                BlockKind::FrontMatter => tag = META,
                BlockKind::Table => tag = TABLE,
                BlockKind::ThematicBreak => tag = RULE,
                BlockKind::HtmlBlock => tag = HTML,
                _ => {}
            }
        }
        let key = line_key(src, tag, prefix, lang);
        let sections = match cache.get(&key) {
            Some(c) => Arc::clone(c),
            None => {
                let made = Arc::new(line_sections(src, tag, prefix, lang, look));
                cache.insert(key, Arc::clone(&made));
                made
            }
        };
        for sec in sections.iter() {
            job.sections.push(LayoutSection {
                leading_space: sec.leading_space,
                wrap_indent: sec.wrap_indent,
                byte_range: ByteIndex(sec.byte_range.start.0 + r.start)..ByteIndex(sec.byte_range.end.0 + r.start),
                format: sec.format.clone(),
            });
        }
    }
    if job.sections.is_empty() {
        job.sections.push(LayoutSection { leading_space: 0.0, wrap_indent: 0.0, byte_range: ByteIndex(0)..ByteIndex(text.len()), format: base });
    }
    job
}
