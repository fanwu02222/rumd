//! 只读块的排版与绘制。
//!
//! 每个块先排成一个 [`BlockLayout`]（按绘制顺序排好的元素列表，坐标相对块的左上角），
//! 再由 [`paint`] 画出来。排版结果由 [`super::Editor`] 按块缓存，所以只有内容、宽度或主题
//! 变了的块才需要重新排版。聚焦的块（`TextEdit`）和只读的块共用 [`chrome`]，保证聚焦前后
//! 文字的位置不变。

use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use egui::text::{CCursor, LayoutJob};
use egui::{
    Color32, Context, CornerRadius, FontId, Galley, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, TextureHandle, Ui,
    Vec2, pos2, vec2,
};

use crate::block::{Block, BlockId, BlockKind, ListMarker};
use crate::code_highlight;
use crate::images::{ImageState, ImageStore};
use crate::inline::{InlineLink, InlineStyle};
use crate::table::{self, Align};
use crate::theme::{EditorPalette, Typography};

/// 只读图片的最大显示高度（像素）。
const MAX_IMAGE_HEIGHT: f32 = 560.0;
/// 任务复选框的边长（像素）。
const CHECK_SIZE: f32 = 15.0;

/// 由正文字号导出的各种尺寸。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// 正文字号
    pub em: f32,
    /// 正文行高
    pub line: f32,
    /// 代码行高
    pub code_line: f32,
    /// 空行块的高度
    pub blank: f32,
}

impl Metrics {
    pub fn new(typography: &Typography) -> Self {
        Self {
            em: typography.body,
            line: typography.body_line_height(),
            code_line: typography.code * typography.line_height,
            blank: typography.body * 1.3,
        }
    }

    /// 代码块、表格等的内边距。
    pub fn block_pad(&self) -> f32 {
        self.em * 0.7
    }
}

/// 只和外观有关的参数，排版和绘制都用它。
#[derive(Clone, Copy)]
pub struct Look<'a> {
    pub palette: &'a EditorPalette,
    pub typography: &'a Typography,
    pub metrics: Metrics,
}

impl<'a> Look<'a> {
    pub fn new(palette: &'a EditorPalette, typography: &'a Typography) -> Self {
        Self { palette, typography, metrics: Metrics::new(typography) }
    }
}

/// 标题 / 列表项前面的结构标记。
#[derive(Clone, Debug)]
pub enum Marker {
    /// 标题的 `#`（重复到对应级别），画在文字左边
    Heading(u8),
    /// 无序列表的项目符号，中心在 `x`
    Bullet { x: f32 },
    /// 有序列表的编号，右边缘在 `right`
    Number { text: String, right: f32 },
    /// 任务列表的复选框
    Checkbox { rect: Rect, checked: bool },
}

/// 块的“外框”：文字从哪里开始、上下留多少、要不要底色。
#[derive(Clone, Debug)]
pub struct Chrome {
    /// 文字相对块左上角的横向偏移
    pub x: f32,
    /// 文字右侧留白（聚焦时编辑框到这里为止）
    pub right: f32,
    /// 上下内边距
    pub pad_y: f32,
    /// 底色圆角；None 表示不画底色
    pub background: Option<u8>,
    /// 画左边的引用竖条
    pub quote_bar: bool,
    pub marker: Option<Marker>,
}

/// 一段可以点击定位的文字。`pos` 是绘制位置（相对块左上角）。
pub struct TextHit {
    pub pos: Vec2,
    pub galley: Arc<Galley>,
    /// 渲染字符 -> 可编辑文本字符；None 表示一一对应
    pub map: Option<Arc<Vec<u32>>>,
    /// 可编辑文本的字符数
    pub len: usize,
}

impl TextHit {
    /// 文字区域（相对块）。
    pub fn rect(&self) -> Rect {
        Rect::from_min_size(pos2(self.pos.x, self.pos.y), self.galley.size())
    }
}

/// 表格里的一个单元格：外框、文字及其绘制位置。
pub struct TableCell {
    pub rect: Rect,
    pub pos: Vec2,
    pub galley: Arc<Galley>,
    /// 表头
    pub head: bool,
    /// 这一行在表格源码里的起始字符下标（点击时把光标放过去）
    pub line_start: usize,
}

/// 绘制元素，坐标相对块的左上角。
pub enum Part {
    Galley(Vec2, Arc<Galley>),
    Fill(Rect, Color32, u8),
    Frame(Rect, Color32, f32, u8),
    Line(Vec2, Vec2, Color32, f32),
    Image(Rect, TextureHandle),
    Table { rect: Rect, cells: Vec<TableCell>, head_bg: Color32, rule: Color32 },
}

/// 一个只读块的排版结果。
pub struct BlockLayout {
    pub id: BlockId,
    pub width: f32,
    pub size: Vec2,
    pub chrome: Chrome,
    pub parts: Vec<Part>,
    pub hits: Vec<TextHit>,
    /// 文字区域里的链接（范围是渲染字符下标）
    pub links: Vec<InlineLink>,
    /// 任务复选框的位置（点击切换勾选）
    pub checkbox: Option<Rect>,
    /// 图片的位置和它的语法在可编辑文本里的起始下标
    pub images: Vec<(Rect, usize)>,
    /// 还有图片在加载：布局会变，暂时不能缓存
    pub settling: bool,
}

/// 排版时需要的参数。
pub struct LayoutEnv<'a> {
    pub look: Look<'a>,
    pub images: &'a mut ImageStore,
    pub dir: Option<&'a Path>,
}

fn job_galley(ctx: &Context, job: LayoutJob) -> Arc<Galley> {
    ctx.fonts_mut(|f| f.layout_job(job))
}

/// 不走 Markdown 的纯文字（提示、标记之类），按 `\n` 断行。
fn plain_job(text: &str, font: FontId, color: Color32, line_height: f32, wrap_width: f32) -> LayoutJob {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, wrap_width);
    job.break_on_newline = true;
    job.keep_trailing_whitespace = true;
    for section in &mut job.sections {
        section.format.line_height = Some(line_height);
    }
    job
}

/// 单行文字（结构标记、占位提示之类）。
pub fn text_galley(ctx: &Context, text: impl Into<String>, font: FontId, color: Color32, line_height: f32) -> Arc<Galley> {
    job_galley(ctx, plain_job(&text.into(), font, color, line_height, f32::INFINITY))
}

pub fn body_style(look: &Look<'_>, width: f32) -> InlineStyle {
    InlineStyle::new(look.typography.body_font(), look.palette.text, look.metrics.line)
        .bold(look.typography.bold.clone())
        .wrap(width)
}

pub fn heading_style(look: &Look<'_>, level: u8, width: f32) -> InlineStyle {
    let font = look.typography.heading_font(level);
    let color = look.palette.heading[(level.clamp(1, 6) - 1) as usize];
    InlineStyle::new(font, color, font_size(&look.typography, level) * 1.3)
        .bold(look.typography.bold.clone())
        .wrap(width)
}

/// 标题字号（行高按它的 1.3 倍算，和 [`chrome`] 里的标记保持一致）。
fn font_size(typography: &Typography, level: u8) -> f32 {
    typography.heading_font(level).size
}

/// 计算块的外框和结构标记。
pub fn chrome(ctx: &Context, kind: &BlockKind, look: &Look<'_>) -> Chrome {
    let Metrics { em, line, .. } = look.metrics;
    let (palette, typography) = (look.palette, look.typography);
    let mut c = Chrome { x: 0.0, right: 0.0, pad_y: 0.0, background: None, quote_bar: false, marker: None };
    match kind {
        BlockKind::Heading { level } => {
            c.marker = Some(Marker::Heading(*level));
            let line_height = font_size(typography, *level) * 1.3;
            c.x = text_galley(ctx, "# ".repeat(*level as usize), typography.heading_font(*level), palette.marker, line_height).size().x;
        }
        BlockKind::Quote => {
            c.x = em * 1.2;
            c.quote_bar = true;
            c.pad_y = em * 0.35;
            c.background = Some(4);
        }
        BlockKind::ListItem { indent, marker, task } => {
            let x = *indent as f32 * em * 0.45;
            match task {
                Some(checked) => {
                    let top = (line - CHECK_SIZE).max(0.0) / 2.0;
                    c.marker = Some(Marker::Checkbox { rect: Rect::from_min_size(pos2(x, top), vec2(CHECK_SIZE, CHECK_SIZE)), checked: *checked });
                    c.x = x + CHECK_SIZE + em * 0.5;
                }
                None => match marker {
                    ListMarker::Bullet(_) => {
                        c.marker = Some(Marker::Bullet { x: x + em * 0.5 });
                        c.x = x + em * 1.15;
                    }
                    ListMarker::Number { start, delim } => {
                        let right = x + em * 1.5;
                        c.marker = Some(Marker::Number { text: format!("{start}{delim}"), right });
                        c.x = right + em * 0.45;
                    }
                },
            }
        }
        BlockKind::CodeBlock { .. } | BlockKind::MathBlock { .. } | BlockKind::FrontMatter | BlockKind::Table | BlockKind::HtmlBlock => {
            c.x = look.metrics.block_pad();
            c.right = c.x;
            c.pad_y = c.x;
            c.background = Some(6);
        }
        _ => {}
    }
    c
}

/// 结构标记的绘制内容。标记是单独排版的文字，不占布局，直接画在块上。
pub fn marker_shapes(ctx: &Context, chrome: &Chrome, origin: Pos2, look: &Look<'_>) -> Vec<Shape> {
    let Some(marker) = &chrome.marker else { return Vec::new() };
    let (palette, typography) = (look.palette, look.typography);
    match marker {
        Marker::Heading(level) => {
            let line_height = font_size(typography, *level) * 1.3;
            let galley = text_galley(ctx, "# ".repeat(*level as usize), typography.heading_font(*level), palette.marker, line_height);
            vec![Shape::galley(origin, galley, Color32::PLACEHOLDER)]
        }
        Marker::Bullet { x } => {
            let galley = text_galley(ctx, "\u{2022}", typography.body_font(), palette.bullet, look.metrics.line);
            vec![Shape::galley(origin + vec2(*x - galley.size().x / 2.0, 0.0), galley, Color32::PLACEHOLDER)]
        }
        Marker::Number { text, right } => {
            let galley = text_galley(ctx, text.clone(), typography.body_font(), palette.bullet, look.metrics.line);
            vec![Shape::galley(origin + vec2(right - galley.size().x, 0.0), galley, Color32::PLACEHOLDER)]
        }
        Marker::Checkbox { rect, checked } => checkbox_shapes(rect.translate(origin.to_vec2()), *checked, palette),
    }
}

fn checkbox_shapes(rect: Rect, checked: bool, palette: &EditorPalette) -> Vec<Shape> {
    if !checked {
        return vec![Shape::rect_stroke(rect.shrink(0.5), CornerRadius::same(3), Stroke::new(1.25, palette.task_todo), StrokeKind::Inside)];
    }
    // 对勾：两段折线，按复选框大小缩放
    let k = rect.width() / CHECK_SIZE;
    let a = rect.min + vec2(3.5, 8.0) * k;
    let b = rect.min + vec2(6.5, 11.0) * k;
    let c = rect.min + vec2(11.5, 4.5) * k;
    let stroke = Stroke::new(1.6, palette.paper);
    vec![
        Shape::rect_filled(rect, CornerRadius::same(3), palette.task_done),
        Shape::line_segment([a, b], stroke),
        Shape::line_segment([b, c], stroke),
    ]
}

/// 块的底色 / 引用竖条。聚焦的块知道自己的高度之后也用它。
pub fn background_shapes(chrome: &Chrome, rect: Rect, palette: &EditorPalette) -> Vec<Shape> {
    let mut shapes = Vec::new();
    if let Some(radius) = chrome.background {
        shapes.push(Shape::rect_filled(rect, CornerRadius::same(radius), palette.block_bg));
    }
    if chrome.quote_bar {
        let bar = Rect::from_min_max(rect.min, pos2(rect.left() + 3.0, rect.bottom()));
        shapes.push(Shape::rect_filled(bar, CornerRadius::ZERO, palette.quote_bar));
    }
    shapes
}

/// 块前间距（像素）。空行块承担块与块之间的间距；连续的空行、文首文末的空行各占一整行。
pub fn space_before(metrics: &Metrics, kind: &BlockKind, prev: Option<&BlockKind>, next: Option<&BlockKind>) -> f32 {
    let em = metrics.em;
    match kind {
        BlockKind::Blank => {
            let between = prev.is_some_and(|p| !matches!(p, BlockKind::Blank)) && next.is_some_and(|n| !matches!(n, BlockKind::Blank));
            if !between {
                return metrics.blank;
            }
            match (prev, next) {
                (_, Some(BlockKind::Heading { level })) if *level <= 2 => em * 1.0,
                (_, Some(BlockKind::Heading { .. })) => em * 0.85,
                (Some(BlockKind::ListItem { .. }) | Some(BlockKind::Quote), Some(BlockKind::ListItem { .. }) | Some(BlockKind::Quote)) => em * 0.45,
                _ => em * 0.8,
            }
        }
        BlockKind::Heading { level } => em * if *level <= 2 { 0.35 } else { 0.25 },
        BlockKind::ListItem { .. } | BlockKind::Quote => match prev {
            Some(BlockKind::ListItem { .. }) | Some(BlockKind::Quote) => em * 0.12,
            Some(BlockKind::Blank) => 0.0,
            _ => em * 0.35,
        },
        BlockKind::CodeBlock { .. } | BlockKind::MathBlock { .. } | BlockKind::Table | BlockKind::HtmlBlock | BlockKind::FrontMatter => em * 0.3,
        _ => 0.0,
    }
}

/// 排一段行内 Markdown：加进绘制列表并记为可点击的文字，返回 galley。
fn push_inline(ctx: &Context, l: &mut BlockLayout, text: &str, style: InlineStyle, look: &Look<'_>, pos: Vec2) -> Arc<Galley> {
    let out = crate::inline::render(text, &style, look.palette);
    let galley = job_galley(ctx, out.job);
    l.parts.push(Part::Galley(pos, galley.clone()));
    l.hits.push(TextHit { pos, galley: galley.clone(), map: Some(Arc::new(out.map)), len: text.chars().count() });
    l.links = out.links;
    galley
}

/// 代码块这类等宽 + 语法高亮的文字，带内边距。
fn push_code(ctx: &Context, l: &mut BlockLayout, text: &str, lang: &str, look: &Look<'_>) -> Arc<Galley> {
    let pad = look.metrics.block_pad();
    let job = code_highlight::code_job(text, lang, look.typography.code_font(), look.metrics.code_line, look.palette, l.width - 2.0 * pad);
    let galley = job_galley(ctx, job);
    l.size.y = galley.size().y + 2.0 * pad;
    l.hits.push(TextHit { pos: vec2(pad, pad), galley: galley.clone(), map: None, len: text.chars().count() });
    l.parts.push(Part::Galley(vec2(pad, pad), galley.clone()));
    galley
}

/// 把排好版的文字整体换成一种颜色（front matter 不做语法高亮）。
fn recolor(ctx: &Context, galley: &Galley, color: Color32) -> Arc<Galley> {
    let mut job = (*galley.job).clone();
    for section in &mut job.sections {
        section.format.color = color;
        section.format.background = Color32::TRANSPARENT;
    }
    job_galley(ctx, job)
}

/// 图片显示不了时的占位框，返回高度。
fn placeholder(ctx: &Context, l: &mut BlockLayout, em: f32, palette: &EditorPalette, text: &str, pos: Vec2, max_w: f32) -> f32 {
    let width = max_w.min(em * 24.0);
    let pad = em * 0.4;
    let galley = job_galley(ctx, plain_job(text, FontId::proportional(em * 0.8), palette.warning, em * 1.3, width - 2.0 * pad));
    let height = galley.size().y + 2.0 * pad;
    let rect = Rect::from_min_size(pos2(pos.x, pos.y), vec2(width, height));
    l.parts.push(Part::Frame(rect, palette.image_border, 1.0, 4));
    l.parts.push(Part::Galley(pos + vec2(pad, pad), galley));
    height
}

/// 排一张图片，返回它的高度。`char_at` 是图片语法在可编辑文本里的起始下标。
fn place_image(ctx: &Context, l: &mut BlockLayout, env: &mut LayoutEnv<'_>, url: &str, pos: Vec2, max_w: f32, char_at: usize) -> f32 {
    let (em, palette) = (env.look.metrics.em, env.look.palette);
    match env.images.get(url, env.dir) {
        ImageState::Ready(texture, [w, h]) if w > 0 && h > 0 => {
            let scale = (max_w / w as f32).min(MAX_IMAGE_HEIGHT / h as f32).min(1.0);
            let rect = Rect::from_min_size(pos2(pos.x, pos.y), vec2(w as f32 * scale, h as f32 * scale));
            l.parts.push(Part::Image(rect, texture));
            l.images.push((rect, char_at));
            rect.height()
        }
        ImageState::Ready(..) => {
            let text = format!("无法显示图片：尺寸为 0（{url}）");
            placeholder(ctx, l, em, palette, &text, pos, max_w)
        }
        ImageState::Loading => {
            l.settling = true;
            placeholder(ctx, l, em, palette, "图片加载中…", pos, max_w)
        }
        ImageState::Failed(reason) => {
            let text = format!("无法显示图片：{reason}（{url}）");
            placeholder(ctx, l, em, palette, &text, pos, max_w)
        }
    }
}

/// 排一个只读块。`text` 是块的可编辑文本。
pub fn layout(ctx: &Context, block: &Block, text: &str, width: f32, env: &mut LayoutEnv<'_>) -> BlockLayout {
    let look = env.look;
    let Metrics { em, line, .. } = look.metrics;
    let palette = look.palette;
    let mut l = BlockLayout {
        id: block.id,
        width,
        size: vec2(width, 0.0),
        chrome: chrome(ctx, &block.kind, &look),
        parts: Vec::new(),
        hits: Vec::new(),
        links: Vec::new(),
        checkbox: None,
        images: Vec::new(),
        settling: false,
    };
    // 文字的横向起点（结构标记之后）
    let x = l.chrome.x;

    match &block.kind {
        BlockKind::Blank => l.size.y = look.metrics.blank,

        BlockKind::Paragraph => {
            let (images, has_text) = crate::inline::scan_images(text);
            let mut y = 0.0;
            if has_text || images.is_empty() {
                let galley = push_inline(ctx, &mut l, text, body_style(&look, width), &look, vec2(0.0, 0.0));
                y = galley.size().y;
            }
            for image in &images {
                if y > 0.0 {
                    y += em * 0.6;
                }
                let at = text[..image.range.start.min(text.len())].chars().count();
                y += place_image(ctx, &mut l, env, &image.url, vec2(0.0, y), width, at);
            }
            l.size.y = y.max(line);
        }

        BlockKind::Heading { level } => {
            let level = *level;
            let galley = push_inline(ctx, &mut l, text, heading_style(&look, level, width - x), &look, vec2(x, 0.0));
            let mut y = galley.size().y;
            if level <= 2 {
                y += em * 0.25;
                l.parts.push(Part::Line(vec2(0.0, y), vec2(width, y), palette.rule, 1.0));
                y += 1.0;
            }
            l.size.y = y;
        }

        BlockKind::Quote => {
            let pad_y = l.chrome.pad_y;
            let mut style = body_style(&look, width - x);
            style.color = palette.quote_text;
            let galley = push_inline(ctx, &mut l, text, style, &look, vec2(x, pad_y));
            l.size.y = galley.size().y + 2.0 * pad_y;
        }

        BlockKind::ListItem { task: Some(checked), .. } => {
            l.checkbox = match &l.chrome.marker {
                Some(Marker::Checkbox { rect, .. }) => Some(*rect),
                _ => None,
            };
            let mut style = body_style(&look, width - x);
            if *checked {
                style.color = palette.task_done;
                style.strikethrough = true;
            }
            let galley = push_inline(ctx, &mut l, text, style, &look, vec2(x, 0.0));
            l.size.y = galley.size().y.max(line);
        }

        BlockKind::ListItem { .. } => {
            let galley = push_inline(ctx, &mut l, text, body_style(&look, width - x), &look, vec2(x, 0.0));
            l.size.y = galley.size().y.max(line);
        }

        BlockKind::CodeBlock { lang, .. } => {
            push_code(ctx, &mut l, text, lang.trim(), &look);
            l.parts.push(Part::Frame(Rect::from_min_size(pos2(0.0, 0.0), l.size), palette.block_border, 1.0, 6));
        }

        BlockKind::MathBlock { .. } | BlockKind::FrontMatter | BlockKind::HtmlBlock => {
            let lang = if matches!(block.kind, BlockKind::HtmlBlock) { "html" } else { "" };
            let galley = push_code(ctx, &mut l, text, lang, &look);
            if matches!(block.kind, BlockKind::FrontMatter) {
                let galley = recolor(ctx, &galley, palette.front_matter);
                if let Some(hit) = l.hits.last_mut() {
                    hit.galley = galley.clone();
                }
                if let Some(Part::Galley(_, g)) = l.parts.last_mut() {
                    *g = galley;
                }
            }
        }

        BlockKind::Table => match table::parse(text) {
            Some(t) => {
                let (rect, cells) = layout_table(ctx, &t, text, width, &look);
                l.size = rect.size();
                l.parts.push(Part::Table { rect, cells, head_bg: palette.table_head_bg, rule: palette.rule });
            }
            // 分隔行不合法之类的：当源码显示
            None => {
                push_code(ctx, &mut l, text, "", &look);
            }
        },

        BlockKind::ThematicBreak => {
            l.parts.push(Part::Line(vec2(0.0, em * 0.6), vec2(width, em * 0.6), palette.rule, 2.0));
            l.size.y = em * 1.2;
        }
    }
    l
}

/// 表格：列宽按各列的自然宽度比例分配，整张表占满可用宽度。
fn layout_table(ctx: &Context, t: &table::Table, text: &str, width: f32, look: &Look<'_>) -> (Rect, Vec<TableCell>) {
    let metrics = look.metrics;
    let (palette, typography) = (look.palette, look.typography);
    let cols = t.cols();
    let cell_pad = metrics.em * 0.55;
    let inner = |w: f32| (w - 2.0 * cell_pad).max(metrics.em);

    // 每一行在源码里的起始字符下标
    let mut line_starts = Vec::with_capacity(t.rows.len());
    let mut start = 0;
    for line in text.split('\n') {
        line_starts.push(start);
        start += line.chars().count() + 1;
    }

    // 自然宽度：不换行时这一列最宽的单元格
    let measure = InlineStyle::new(typography.body_font(), palette.text, metrics.line)
        .bold(typography.bold.clone())
        .wrap(f32::INFINITY);
    let mut natural = vec![metrics.em * 2.5; cols];
    for row in &t.rows {
        for (c, cell) in row.iter().enumerate() {
            let w = job_galley(ctx, crate::inline::render(cell, &measure, palette).job).size().x;
            natural[c] = natural[c].max(w + 2.0 * cell_pad);
        }
    }
    // 按比例缩放到可用宽度（每列不小于 2em，缩放后统一再对齐一次总宽）
    let total: f32 = natural.iter().sum();
    let min_w = metrics.em * 2.0;
    let widths: Vec<f32> = natural.iter().map(|w| (w * width / total).max(min_w)).collect();
    let used: f32 = widths.iter().sum();
    let widths: Vec<f32> = widths.iter().map(|w| w * width / used).collect();

    let mut cells = Vec::new();
    let mut y = 0.0;
    for (r, row) in t.rows.iter().enumerate() {
        let head = r == 0;
        // 表头用粗体
        let mut font = typography.body_font();
        if head {
            if let Some(family) = &typography.bold {
                font.family = family.clone();
            }
        }
        let mut row_height = metrics.line;
        let mut laid = Vec::with_capacity(cols);
        for (c, cell) in row.iter().enumerate() {
            let style = InlineStyle::new(font.clone(), palette.text, metrics.line)
                .bold(typography.bold.clone())
                .wrap(inner(widths[c]));
            let galley = job_galley(ctx, crate::inline::render(cell, &style, palette).job);
            row_height = row_height.max(galley.size().y);
            laid.push(galley);
        }
        let mut x = 0.0;
        for (c, galley) in laid.into_iter().enumerate() {
            let free = (inner(widths[c]) - galley.size().x).max(0.0);
            let offset = match t.aligns[c] {
                Align::Left => 0.0,
                Align::Center => free / 2.0,
                Align::Right => free,
            };
            cells.push(TableCell {
                rect: Rect::from_min_size(pos2(x, y), vec2(widths[c], row_height)),
                pos: vec2(x + cell_pad + offset, y + (row_height - galley.size().y) / 2.0),
                galley,
                head,
                line_start: line_starts.get(r).copied().unwrap_or(0),
            });
            x += widths[c];
        }
        y += row_height;
    }
    (Rect::from_min_size(pos2(0.0, 0.0), vec2(width, y)), cells)
}

/// 渲染字符范围 `[a, b)` 在 galley 里占的矩形；跨行时每行一个。`a == b` 时返回空。
pub fn range_rects(galley: &Galley, a: usize, b: usize) -> Vec<Rect> {
    let total = galley.job.text.chars().count();
    let (a, b) = (a.min(b).min(total), a.max(b).min(total));
    if a >= b || galley.rows.is_empty() {
        return Vec::new();
    }
    let first = galley.pos_from_cursor(CCursor::new(a));
    let last = galley.pos_from_cursor(CCursor::new(b));
    let row0 = galley.layout_from_cursor(CCursor::new(a)).row;
    let mut row1 = galley.layout_from_cursor(CCursor::new(b)).row.min(galley.rows.len() - 1);
    // `b` 正好落在下一行行首时，不要在下一行留一条零宽的矩形
    if row1 > row0 && last.left() <= galley.rows[row1].rect().left() + 0.5 {
        row1 -= 1;
    }
    (row0..=row1)
        .map(|r| {
            let row = &galley.rows[r];
            let x0 = if r == row0 { first.left() } else { row.rect().left() };
            let x1 = if r == row1 { last.left() } else { row.rect().right() };
            Rect::from_min_max(pos2(x0, row.min_y()), pos2(x1.max(x0), row.max_y()))
        })
        .collect()
}

/// 可编辑文本的字符下标 -> 第一个文字区域里的渲染下标（落在隐藏的标记上时取它后面那个字符）。
fn rendered_index(hit: &TextHit, source: usize) -> usize {
    match &hit.map {
        None => source.min(hit.len),
        Some(map) => map.iter().position(|s| *s as usize >= source).unwrap_or(map.len()),
    }
}

impl BlockLayout {
    /// 光标在可编辑文本第 `source` 个字符前时的插入符矩形（块内坐标）。
    pub fn caret_rect(&self, source: usize) -> Option<Rect> {
        let hit = self.hits.first()?;
        Some(hit.galley.pos_from_cursor(CCursor::new(rendered_index(hit, source))).translate(hit.pos))
    }

    /// 可编辑文本的字符范围占的矩形（搜索高亮、选区用）。
    pub fn source_range_rects(&self, range: Range<usize>) -> Vec<Rect> {
        let Some(hit) = self.hits.first() else { return Vec::new() };
        let a = rendered_index(hit, range.start.min(range.end));
        let b = rendered_index(hit, range.start.max(range.end));
        range_rects(&hit.galley, a, b).into_iter().map(|r| r.translate(hit.pos)).collect()
    }

    /// 块内某一点对应的可编辑文本字符下标（点击定位用）：取离该点最近的文字区域。
    /// 没有文字区域时（表格）定位到被点的那一行的行首。
    pub fn char_at(&self, local: Vec2) -> Option<usize> {
        let point = pos2(local.x, local.y);
        let mut best: Option<(f32, usize)> = None;
        for hit in &self.hits {
            let rendered = hit.galley.cursor_from_pos(local - hit.pos).index.0;
            let source = match &hit.map {
                None => rendered.min(hit.len),
                Some(map) => map.get(rendered).map_or(hit.len, |s| *s as usize),
            };
            let d = hit.rect().distance_sq_to_pos(point);
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, source));
            }
        }
        if let Some((_, source)) = best {
            return Some(source);
        }
        for part in &self.parts {
            if let Part::Table { cells, .. } = part {
                return cells.iter().find(|c| c.rect.contains(point)).map(|c| c.line_start);
            }
        }
        None
    }

    /// 第 `index` 个链接占的矩形。
    pub fn link_rects(&self, index: usize) -> Vec<Rect> {
        let Some(hit) = self.hits.first() else { return Vec::new() };
        let Some(link) = self.links.get(index) else { return Vec::new() };
        range_rects(&hit.galley, link.range.start as usize, link.range.end as usize)
            .into_iter()
            .map(|r| r.translate(hit.pos))
            .collect()
    }

    /// 块内某点落在哪个链接上。
    pub fn link_at(&self, local: Vec2) -> Option<usize> {
        let point = pos2(local.x, local.y);
        (0..self.links.len()).find(|i| self.link_rects(*i).iter().any(|r| r.contains(point)))
    }

    /// 块内某点落在哪张图片上：返回它的语法在可编辑文本里的起始下标。
    pub fn image_at(&self, local: Vec2) -> Option<usize> {
        let point = pos2(local.x, local.y);
        self.images.iter().find(|(r, _)| r.contains(point)).map(|(_, at)| *at)
    }

}

impl BlockLayout {
    /// 可编辑文本的字符数。
    pub fn source_len(&self) -> usize {
        self.hits.first().map_or(0, |hit| hit.len)
    }

    /// 文字行数。
    pub fn rows(&self) -> usize {
        self.hits.first().map_or(0, |hit| hit.galley.rows.len())
    }

    /// 可编辑文本第 `source` 个字符所在行的行号。
    pub fn row_of(&self, source: usize) -> Option<usize> {
        let hit = self.hits.first()?;
        Some(hit.galley.layout_from_cursor(CCursor::new(rendered_index(hit, source))).row)
    }

    /// 第 `row` 行上横坐标为 `local_x`（块内坐标）的位置对应的可编辑文本字符下标。
    pub fn index_at_row(&self, local_x: f32, row: usize) -> Option<usize> {
        let hit = self.hits.first()?;
        let row = hit.galley.rows.get(row)?;
        let y = (row.min_y() + row.max_y()) / 2.0;
        let rendered = hit.galley.cursor_from_pos(vec2(local_x - hit.pos.x, y)).index.0;
        Some(match &hit.map {
            None => rendered.min(hit.len),
            Some(map) => map.get(rendered).map_or(hit.len, |s| *s as usize),
        })
    }
}

fn block_painter(ui: &Ui, layout: &BlockLayout, origin: Pos2) -> Painter {
    let rect = Rect::from_min_size(origin, layout.size);
    ui.painter_at(ui.clip_rect().intersect(rect.expand(2.0)))
}

/// 画块的底色和引用竖条（在文字下面）。
pub fn paint_back(ui: &Ui, layout: &BlockLayout, origin: Pos2, look: &Look<'_>) {
    let rect = Rect::from_min_size(origin, layout.size);
    let painter = block_painter(ui, layout, origin);
    for shape in background_shapes(&layout.chrome, rect, look.palette) {
        painter.add(shape);
    }
}

/// 画块的内容和结构标记。
pub fn paint_front(ui: &Ui, layout: &BlockLayout, origin: Pos2, look: &Look<'_>) {
    let painter = block_painter(ui, layout, origin);
    let offset = origin.to_vec2();
    for part in &layout.parts {
        match part {
            Part::Galley(pos, galley) => painter.galley(origin + *pos, galley.clone(), Color32::PLACEHOLDER),
            Part::Fill(r, color, radius) => {
                painter.rect_filled(r.translate(offset), CornerRadius::same(*radius), *color);
            }
            Part::Frame(r, color, width, radius) => {
                painter.rect_stroke(
                    r.translate(offset),
                    CornerRadius::same(*radius),
                    Stroke::new(*width, *color),
                    StrokeKind::Inside,
                );
            }
            Part::Line(a, b, color, width) => {
                painter.line_segment([origin + *a, origin + *b], Stroke::new(*width, *color));
            }
            Part::Image(r, texture) => {
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                painter.image(texture.id(), r.translate(offset), uv, Color32::WHITE);
            }
            Part::Table { rect, cells, head_bg, rule } => {
                paint_table(&painter, rect.translate(offset), cells, *head_bg, *rule, origin);
            }
        }
    }
    for shape in marker_shapes(ui.ctx(), &layout.chrome, origin, look) {
        painter.add(shape);
    }
}

/// 画一个只读块。`origin` 是块的左上角（屏幕坐标）。
pub fn paint(ui: &Ui, layout: &BlockLayout, origin: Pos2, look: &Look<'_>) {
    paint_back(ui, layout, origin, look);
    paint_front(ui, layout, origin, look);
}
fn paint_table(painter: &Painter, rect: Rect, cells: &[TableCell], head_bg: Color32, rule: Color32, origin: Pos2) {
    let px = |v: f32| painter.round_to_pixel_center(v);
    let line = Stroke::new(1.0, rule);
    // 表头底色
    let head_bottom = cells.iter().filter(|c| c.head).map(|c| c.rect.bottom()).fold(0.0, f32::max);
    if head_bottom > 0.0 {
        let head = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + head_bottom));
        painter.rect_filled(head, CornerRadius::ZERO, head_bg);
    }
    // 外框
    let (left, right) = (px(rect.left()), px(rect.right() - 1.0));
    let (top, bottom) = (px(rect.top()), px(rect.bottom() - 1.0));
    painter.hline(left..=right, top, line);
    painter.hline(left..=right, bottom, line);
    painter.vline(left, top..=bottom, line);
    painter.vline(right, top..=bottom, line);
    for cell in cells {
        let r = cell.rect.translate(origin.to_vec2());
        // 竖线：最右边一列不画（就是外框的右边）；横线：最下面一行不画
        if r.right() < rect.right() - 0.5 {
            painter.vline(px(r.right()), top..=bottom, line);
        }
        if r.bottom() < rect.bottom() - 0.5 {
            painter.hline(left..=right, px(r.bottom()), if cell.head { Stroke::new(2.0, rule) } else { line });
        }
        painter.galley(origin + cell.pos, cell.galley.clone(), Color32::PLACEHOLDER);
    }
}