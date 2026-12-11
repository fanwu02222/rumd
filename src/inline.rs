//! 行内 Markdown → `LayoutJob`。
//!
//! 一个块的行内内容（去掉 `# `、`- ` 这些块级前缀之后的部分）用 pulldown-cmark 解析，
//! 变成带样式的 [`LayoutJob`]。有两种视图，共用同一套样式规则：
//!
//! * [`render`]：渲染态，不显示 Markdown 标记（`**`、`[]()` 这些），软换行按换行显示。渲染出来的文字和源码
//!   不是逐字对应的，所以同时生成一张映射表（渲染字符 → 源码字符），点击定位光标、
//!   搜索高亮都靠它。
//! * [`render_source`]：编辑态，显示源码，但标记用浅色淡出。文本和源码逐字相同，
//!   可以直接交给 `TextEdit` 的 `layouter`。

use std::ops::Range;

use egui::text::{ByteIndex, LayoutJob};
use egui::{Color32, FontFamily, FontId, Stroke, TextFormat};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use crate::theme::EditorPalette;

/// 完整解析选项。块已经切好了，行内解析用不到，只在没有块结构的地方（比如找图片）使用。
pub fn parser_options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_MATH
}

/// 行内解析选项：不启用表格和任务列表，免得段落里的 `|`、`[ ]` 被当成块级结构。
pub fn inline_options() -> Options {
    Options::ENABLE_STRIKETHROUGH | Options::ENABLE_FOOTNOTES | Options::ENABLE_MATH
}

/// 行内样式栈的一层。进入 `**` 之类的标记时压栈，退出时弹栈。
#[derive(Clone, Debug, PartialEq)]
enum Style {
    Emphasis,
    Strong,
    Strikethrough,
    Code,
    /// 链接 / 图片
    Link { url: String, title: String, image: bool },
    Sup,
    Sub,
}

/// 渲染文本中的一段链接 / 图片。
#[derive(Clone, Debug, PartialEq)]
pub struct InlineLink {
    /// 在渲染文本里的字符范围
    pub range: Range<u32>,
    pub url: String,
    pub title: String,
    pub image: bool,
}

/// 段落里的一张图片。
#[derive(Clone, Debug, PartialEq)]
pub struct ImageRef {
    /// 图片语法 `![alt](url)` 在所解析文本里的字节范围
    pub range: Range<usize>,
    pub url: String,
    pub title: String,
    /// 替代文字
    pub alt: String,
}

/// 渲染结果。
pub struct InlineOutput {
    pub job: LayoutJob,
    /// 渲染字符 -> 源码字符下标。长度 = 渲染字符数 + 1（最后一项是源码字符数）。
    pub map: Vec<u32>,
    pub links: Vec<InlineLink>,
}

impl InlineOutput {
    /// 渲染文本里的字符下标 -> 源码字符下标（越界时取末尾）。
    pub fn source_char(&self, rendered: usize) -> usize {
        let fallback = self.map.last().copied().unwrap_or(0);
        self.map.get(rendered).copied().unwrap_or(fallback) as usize
    }

    /// 源码字符范围 -> 渲染文本里的字符范围（用于高亮搜索命中）。没有对应的渲染字符时返回 None。
    pub fn rendered_range(&self, source: Range<u32>) -> Option<Range<u32>> {
        let mut start = None;
        let mut end = None;
        for (i, s) in self.map.iter().enumerate() {
            if *s >= source.start && *s < source.end {
                start.get_or_insert(i as u32);
                end = Some(i as u32 + 1);
            }
        }
        Some(start?..end?)
    }
}

/// 基础排版参数：进入行内解析之前的外层字体、颜色、行高。
#[derive(Clone, Debug, PartialEq)]
pub struct InlineStyle {
    pub font: FontId,
    pub color: Color32,
    /// 行高（像素）
    pub line_height: f32,
    /// 换行宽度（像素）
    pub wrap_width: f32,
    /// 粗体字体族；None 时用略微放大字号来模拟粗体
    pub bold: Option<FontFamily>,
    /// 编辑态里标记（`**`、`[]()`）的颜色；None 时用调色板的 marker 色
    pub marker: Option<Color32>,
    /// 整段文字加删除线（已勾选的任务）
    pub strikethrough: bool,
}

impl InlineStyle {
    pub fn new(font: FontId, color: Color32, line_height: f32) -> Self {
        Self {
            font,
            color,
            line_height,
            wrap_width: f32::INFINITY,
            bold: None,
            marker: None,
            strikethrough: false,
        }
    }

    pub fn wrap(mut self, width: f32) -> Self {
        self.wrap_width = width;
        self
    }

    pub fn bold(mut self, family: Option<FontFamily>) -> Self {
        self.bold = family;
        self
    }

    pub fn marker(mut self, color: Color32) -> Self {
        self.marker = Some(color);
        self
    }

    pub fn struck(mut self, on: bool) -> Self {
        self.strikethrough = on;
        self
    }
}

/// 渲染态：不显示 Markdown 标记。`text` 是块的可编辑文本（可以含换行）。
pub fn render(text: &str, style: &InlineStyle, palette: &EditorPalette) -> InlineOutput {
    let mut b = JobBuilder::new(text, style, palette, true);
    b.run(text);
    b.finish()
}

/// 编辑态：显示源码，标记用浅色淡出。返回的 `LayoutJob` 的文本和 `text` 逐字相同。
pub fn render_source(text: &str, style: &InlineStyle, palette: &EditorPalette) -> LayoutJob {
    let mut b = JobBuilder::new(text, style, palette, false);
    b.run(text);
    b.finish().job
}

/// 找出 `text` 里的全部图片。第二个返回值表示除图片和空白之外是否还有别的内容。
pub fn scan_images(text: &str) -> (Vec<ImageRef>, bool) {
    let mut images: Vec<ImageRef> = Vec::new();
    // 正在读取替代文字的图片（可以嵌套）
    let mut open: Vec<usize> = Vec::new();
    let mut has_text = false;
    for (event, range) in Parser::new_ext(text, parser_options()).into_offset_iter() {
        match event {
            Event::Start(Tag::Image { dest_url, title, .. }) => {
                open.push(images.len());
                images.push(ImageRef {
                    range,
                    url: dest_url.into_string(),
                    title: title.into_string(),
                    alt: String::new(),
                });
            }
            Event::End(TagEnd::Image) => {
                open.pop();
            }
            Event::Text(t) | Event::Code(t) => match open.last() {
                Some(&ix) => images[ix].alt.push_str(&t),
                None if !t.trim().is_empty() => has_text = true,
                None => {}
            },
            Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::Html(_)
            | Event::InlineHtml(_)
            | Event::FootnoteReference(_)
            | Event::Rule => {
                if open.is_empty() {
                    has_text = true;
                }
            }
            _ => {}
        }
    }
    (images, has_text)
}

/// 段落是否只由图片和空白组成；是的话返回这些图片。
pub fn images_of(text: &str) -> Option<Vec<ImageRef>> {
    let (images, has_text) = scan_images(text);
    (!has_text && !images.is_empty()).then_some(images)
}

struct JobBuilder<'a> {
    style: &'a InlineStyle,
    palette: &'a EditorPalette,
    /// true = 渲染态（不输出标记）
    hide_markers: bool,
    job: LayoutJob,
    map: Vec<u32>,
    stack: Vec<Style>,
    /// (渲染文本里的起始字符, 源码起始字符)
    link_starts: Vec<(u32, u32)>,
    links: Vec<InlineLink>,
    /// 源码字节偏移 -> 源码字符下标
    byte_to_char: Vec<u32>,
    source_len: u32,
    /// 编辑态：源码里下一个还没输出的字节
    pos: usize,
}

impl<'a> JobBuilder<'a> {
    fn new(source: &str, style: &'a InlineStyle, palette: &'a EditorPalette, hide_markers: bool) -> Self {
        let mut byte_to_char = vec![0u32; source.len() + 1];
        for (ci, (bi, _)) in source.char_indices().enumerate() {
            byte_to_char[bi] = ci as u32;
        }
        let source_len = source.chars().count() as u32;
        *byte_to_char.last_mut().unwrap_or(&mut 0) = source_len;
        let mut job = LayoutJob::default();
        job.wrap.max_width = style.wrap_width;
        job.break_on_newline = true;
        Self {
            style,
            palette,
            hide_markers,
            job,
            map: Vec::new(),
            stack: Vec::new(),
            link_starts: Vec::new(),
            links: Vec::new(),
            byte_to_char,
            source_len,
            pos: 0,
        }
    }

    fn finish(mut self) -> InlineOutput {
        // 空段落也要有一节，否则没有行高
        if self.job.sections.is_empty() {
            let format = self.current_format();
            self.job.append("", 0.0, format);
        }
        self.map.push(self.source_len);
        InlineOutput { job: self.job, map: self.map, links: self.links }
    }

    fn current_char(&self) -> u32 {
        self.map.len() as u32
    }

    fn char_at(&self, byte: usize) -> u32 {
        self.byte_to_char.get(byte).copied().unwrap_or(self.source_len)
    }

    /// 当前样式栈对应的文字格式。
    fn current_format(&self) -> TextFormat {
        let mut format = TextFormat::simple(self.style.font.clone(), self.style.color);
        format.line_height = Some(self.style.line_height);
        for style in &self.stack {
            match style {
                Style::Emphasis => format.italics = true,
                Style::Strong => match &self.style.bold {
                    Some(family) => format.font_id.family = family.clone(),
                    None => format.font_id.size *= 1.06,
                },
                Style::Strikethrough => format.strikethrough = Stroke::new(1.0, format.color),
                Style::Code => {
                    format.font_id = FontId::monospace((self.style.font.size * 0.9).max(10.0));
                    format.color = self.palette.code_text;
                    format.background = self.palette.code_bg;
                }
                Style::Link { image, .. } => {
                    format.color = self.palette.link;
                    if *image {
                        format.background = self.palette.block_bg;
                    } else {
                        format.underline = Stroke::new(1.0, self.palette.link);
                    }
                }
                Style::Sup | Style::Sub => format.font_id.size *= 0.75,
            }
        }
        if self.style.strikethrough {
            format.strikethrough = Stroke::new(1.0, format.color);
        }
        format
    }

    /// 追加一段文字。`rendered` 是显示出来的文字；`src` 是它对应的源码切片，两者可以不等长
    /// （比如 `&amp;` 被解码成 `&`）；`src_start` 是 `src` 第一个字符的源码字符下标。
    ///
    /// 映射规则：开头和结尾逐字相同的部分一一对应，中间不同的部分按比例摊到源码上，
    /// 保证渲染下标递增时源码下标不倒退。
    fn push(&mut self, rendered: &str, src: &str, src_start: u32) {
        if rendered.is_empty() {
            return;
        }
        let chars: Vec<char> = rendered.chars().collect();
        let src_chars: Vec<char> = src.chars().collect();
        let n = chars.len();
        let m = src_chars.len();
        let prefix = chars.iter().zip(&src_chars).take_while(|(a, b)| a == b).count();
        let suffix = chars[prefix..]
            .iter()
            .rev()
            .zip(src_chars[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let (mid_rendered, mid_source) = (n - prefix - suffix, m - prefix - suffix);
        for (i, _) in chars.iter().enumerate() {
            let offset = if i < prefix {
                i
            } else if i >= n - suffix {
                m - (n - i)
            } else if mid_source == 0 || mid_rendered == 0 {
                prefix
            } else {
                prefix + ((i - prefix) * mid_source / mid_rendered).min(mid_source - 1)
            };
            self.map.push(src_start + offset as u32);
        }
        let format = self.current_format();
        self.job.append(rendered, 0.0, format);
    }

    /// 输出源码里 [`Self::pos`, `to`) 这一段标记（`**`、`[]()` 等）。渲染态下跳过，只推进位置。
    fn marker(&mut self, text: &str, to: usize) {
        let to = to.max(self.pos);
        if to > self.pos && !self.hide_markers {
            let raw = text.get(self.pos..to).unwrap_or("");
            let start = self.char_at(self.pos);
            let count = raw.chars().count() as u32;
            let mut format = TextFormat::simple(
                self.style.font.clone(),
                self.style.marker.unwrap_or(self.palette.marker),
            );
            format.line_height = Some(self.style.line_height);
            self.job.append(raw, 0.0, format);
            self.map.extend(start..start + count);
        }
        self.pos = to;
    }

    /// 弹出离栈顶最近的、满足 `pred` 的一层样式。
    fn pop_where(&mut self, pred: impl Fn(&Style) -> bool) -> Option<Style> {
        let at = self.stack.iter().rposition(|s| pred(s))?;
        Some(self.stack.remove(at))
    }

    fn end_link(&mut self) {
        let (start, source) = self.link_starts.pop().unwrap_or((self.current_char(), self.source_len));
        let Some(Style::Link { url, title, image }) = self.pop_where(|s| matches!(s, Style::Link { .. })) else {
            return;
        };
        // 渲染态下没有替代文字的图片留一个占位，免得它在文字里完全看不见
        if self.hide_markers && image && self.current_char() == start {
            self.push("图片", "", source);
        }
        let end = self.current_char();
        self.links.push(InlineLink { range: start..end, url, title, image });
    }

    fn run(&mut self, text: &str) {
        let events: Vec<(Event<'_>, Range<usize>)> =
            Parser::new_ext(text, inline_options()).into_offset_iter().collect();
        for (event, range) in &events {
            let (s, e) = (range.start, range.end);
            let raw = text.get(s..e).unwrap_or("");
            let start = self.char_at(s);
            match event {
                Event::Start(tag) => {
                    self.marker(text, s);
                    match tag {
                        Tag::Emphasis => self.stack.push(Style::Emphasis),
                        Tag::Strong => self.stack.push(Style::Strong),
                        Tag::Strikethrough => self.stack.push(Style::Strikethrough),
                        Tag::Superscript => self.stack.push(Style::Sup),
                        Tag::Subscript => self.stack.push(Style::Sub),
                        Tag::Link { dest_url, title, .. } => {
                            self.link_starts.push((self.current_char(), start));
                            self.stack.push(Style::Link {
                                url: dest_url.to_string(),
                                title: title.to_string(),
                                image: false,
                            });
                        }
                        Tag::Image { dest_url, title, .. } => {
                            self.link_starts.push((self.current_char(), start));
                            self.stack.push(Style::Link {
                                url: dest_url.to_string(),
                                title: title.to_string(),
                                image: true,
                            });
                        }
                        _ => {}
                    }
                }
                Event::End(end) => {
                    self.marker(text, s);
                    match end {
                        TagEnd::Emphasis
                        | TagEnd::Strong
                        | TagEnd::Strikethrough
                        | TagEnd::Superscript
                        | TagEnd::Subscript => {
                            self.pop_where(|s| !matches!(s, Style::Link { .. }));
                        }
                        TagEnd::Link | TagEnd::Image => self.end_link(),
                        _ => {}
                    }
                }
                Event::Text(t) => {
                    self.marker(text, s);
                    if self.hide_markers {
                        self.push(t, raw, start);
                    } else {
                        self.push(raw, raw, start);
                    }
                    self.pos = e;
                }
                Event::Code(t) => {
                    // 源码范围含两侧的反引号，先输出开头的反引号，内容之后再把结尾的反引号当标记输出
                    let lead = raw.len() - raw.trim_start_matches('`').len();
                    let trail = raw.len() - raw.trim_end_matches('`').len();
                    let inner_end = e - trail;
                    self.marker(text, s + lead);
                    self.stack.push(Style::Code);
                    if self.hide_markers {
                        self.push(t, text.get(s + lead..inner_end).unwrap_or(raw), self.char_at(s + lead));
                    } else {
                        let inner = text.get(s + lead..inner_end).unwrap_or("");
                        self.push(inner, inner, self.char_at(s + lead));
                    }
                    self.stack.pop();
                    self.pos = inner_end;
                }
                Event::InlineMath(_) | Event::DisplayMath(_) => {
                    self.marker(text, s);
                    self.stack.push(Style::Code);
                    self.push(raw, raw, start);
                    self.stack.pop();
                    self.pos = e;
                }
                Event::SoftBreak => {
                    self.marker(text, s);
                    if self.hide_markers {
                        self.push("\n", raw, start);
                    } else {
                        self.push(raw, raw, start);
                    }
                    self.pos = e;
                }
                Event::HardBreak => {
                    self.marker(text, s);
                    if self.hide_markers {
                        self.push("\n", raw, start);
                    } else {
                        self.push(raw, raw, start);
                    }
                    self.pos = e;
                }
                Event::FootnoteReference(_) => {
                    self.marker(text, s);
                    self.stack.push(Style::Link {
                        url: String::new(),
                        title: String::new(),
                        image: false,
                    });
                    self.push(raw, raw, start);
                    self.stack.pop();
                    self.pos = e;
                }
                // HTML、分隔线、任务标记：原样输出
                Event::Html(_) | Event::InlineHtml(_) | Event::Rule | Event::TaskListMarker(_) => {
                    self.marker(text, s);
                    self.push(raw, raw, start);
                    self.pos = e;
                }
            }
        }
        self.marker(text, text.len());
    }
}

/// 给 [`LayoutJob`] 里指定字符范围加上底色（搜索命中高亮）。范围按 `job.text` 的字符下标给出。
pub fn highlight_range(job: &mut LayoutJob, range: Range<u32>, color: Color32) {
    let text_len = job.text.chars().count() as u32;
    let start = range.start.min(text_len);
    let end = range.end.min(text_len).max(start);
    if start == end {
        return;
    }
    let byte_start = char_to_byte(&job.text, start as usize);
    let byte_end = char_to_byte(&job.text, end as usize);
    // 把所有与 [byte_start, byte_end) 相交的节切成 前段 / 中段 / 后段，只给中段上色
    let mut sections = Vec::with_capacity(job.sections.len() + 2);
    for mut section in job.sections.drain(..) {
        let (s, e) = (section.byte_range.start.0, section.byte_range.end.0);
        if e <= byte_start || s >= byte_end {
            sections.push(section);
            continue;
        }
        if s < byte_start {
            let mut head = section.clone();
            head.byte_range.end = ByteIndex(byte_start);
            sections.push(head);
        }
        let mut tail = None;
        if e > byte_end {
            let mut piece = section.clone();
            piece.byte_range.start = ByteIndex(byte_end);
            tail = Some(piece);
        }
        section.byte_range = ByteIndex(s.max(byte_start))..ByteIndex(e.min(byte_end));
        section.format.background = color;
        sections.push(section);
        if let Some(tail) = tail {
            sections.push(tail);
        }
    }
    job.sections = sections;
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map(|(b, _)| b).unwrap_or(s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style() -> InlineStyle {
        InlineStyle::new(FontId::proportional(16.0), Color32::WHITE, 26.0)
    }

    fn source_chars(out: &InlineOutput) -> Vec<usize> {
        (0..out.map.len()).map(|i| out.source_char(i)).collect()
    }

    #[test]
    fn plain_text_maps_one_to_one() {
        let out = render("hello 你好", &style(), &EditorPalette::light());
        assert_eq!(out.job.text, "hello 你好");
        assert_eq!(source_chars(&out), vec![0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn bold_markers_are_hidden() {
        let out = render("a **b** c", &style(), &EditorPalette::light());
        assert_eq!(out.job.text, "a b c");
        // "b" 是源码的第 4 个字符，它后面的空格是第 7 个
        assert_eq!(out.source_char(2), 4);
        assert_eq!(out.source_char(3), 7);
        assert_eq!(out.source_char(5), 9);
    }

    #[test]
    fn links_are_recorded() {
        let out = render("看 [rust](https://rust-lang.org) 这里", &style(), &EditorPalette::light());
        assert_eq!(out.job.text, "看 rust 这里");
        assert_eq!(out.links.len(), 1);
        assert_eq!(out.links[0].url, "https://rust-lang.org");
        assert_eq!(out.links[0].range, 2..6);
        assert!(!out.links[0].image);
    }

    #[test]
    fn soft_break_keeps_newline() {
        let out = render("第一行\n第二行", &style(), &EditorPalette::light());
        assert_eq!(out.job.text, "第一行\n第二行");
        // 7 个字符：映射是“字符数 + 1”，换行符对应源码里的下标 3
        assert_eq!(source_chars(&out), vec![0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(out.source_char(3), 3);
    }

    #[test]
    fn rendered_range_roundtrip() {
        let out = render("x **重点** y", &style(), &EditorPalette::light());
        // "重点" 在源码的 4..6
        assert_eq!(out.rendered_range(4..6), Some(2..4));
    }

    #[test]
    fn entity_maps_back_to_source() {
        // "&amp;" 解码成 "&"：映射不能倒退，也不能越过它
        let out = render("a &amp; b", &style(), &EditorPalette::light());
        assert_eq!(out.job.text, "a & b");
        //            a  ␣  &  a  m  p  ;  ␣  b
        let map = source_chars(&out);
        assert_eq!(map, vec![0, 1, 2, 7, 8, 9]);
        assert!(map.windows(2).all(|w| w[0] <= w[1]), "{map:?}");
    }

    #[test]
    fn code_and_image() {
        let out = render("`x` ![图](a.png \"标题\")", &style(), &EditorPalette::light());
        assert_eq!(out.job.text, "x 图");
        assert_eq!(out.links.len(), 1);
        assert!(out.links[0].image);
        assert_eq!(out.links[0].title, "标题");
        // 没有替代文字的图片留占位
        let out = render("![](a.png)", &style(), &EditorPalette::light());
        assert_eq!(out.job.text, "图片");
    }

    #[test]
    fn source_view_keeps_every_character() {
        let palette = EditorPalette::light();
        for text in [
            "a **b** c",
            "看 [rust](https://rust-lang.org) 这里",
            "`x` ![图](a.png \"标题\")",
            "x ~~y~~ $z$ <b>h</b> [^1]\n下一行  ",
            "",
            "***",
        ] {
            let job = render_source(text, &style(), &palette);
            assert_eq!(job.text, text, "{text:?}");
        }
        // 标记单独成节，才能上淡色
        let job = render_source("a **b**", &style(), &palette);
        assert_eq!(job.sections.len(), 4, "{:?}", job.sections);
    }

    #[test]
    fn scan_images() {
        assert_eq!(images_of("![a](x.png)").unwrap().len(), 1);
        let images = images_of("![a](x.png) ![b](y.png)").unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].alt, "a");
        assert_eq!(images[1].url, "y.png");
        assert_eq!(&"![a](x.png) ![b](y.png)"[images[1].range.clone()], "![b](y.png)");
        assert!(images_of("文字 ![a](x.png)").is_none());
        assert!(images_of("普通文字").is_none());
        assert!(images_of("").is_none());
        // 混排段落里的图片也能找出来
        let (images, has_text) = super::scan_images("前 ![a](x.png) 后");
        assert_eq!(images.len(), 1);
        assert!(has_text);
    }

    #[test]
    fn highlight_splits_sections() {
        let mut job = render_source("abc def", &style(), &EditorPalette::light());
        let before = job.sections.len();
        highlight_range(&mut job, 1..5, Color32::RED);
        assert_eq!(job.text, "abc def");
        assert_eq!(job.sections.len(), before + 2);
        let red: Vec<String> = job
            .sections
            .iter()
            .filter(|s| s.format.background == Color32::RED)
            .map(|s| job.text[s.byte_range.start.0..s.byte_range.end.0].to_owned())
            .collect();
        assert_eq!(red.concat(), "bc d");
        // 各节首尾相接，覆盖整段文字
        let mut next = 0;
        for s in &job.sections {
            assert_eq!(s.byte_range.start.0, next);
            next = s.byte_range.end.0;
        }
        assert_eq!(next, job.text.len());
    }
}