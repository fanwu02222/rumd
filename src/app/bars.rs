//! 标签栏、查找栏、状态栏、侧边栏（大纲）和正文区域。

use egui::{Color32, Id, Key, Layout, Modifiers, RichText, TextEdit, TextWrapMode, Ui};

use super::App;
use crate::config::ThemePreset;
use crate::editor::EditorEnv;

impl App {
    pub(super) fn tab_bar(&mut self, ui: &mut Ui) {
        let active = self.active;
        let tint = self.palette.block_bg;
        let accent = self.palette.link;
        let tabs: Vec<(String, String, bool)> = self
            .tabs
            .iter()
            .map(|t| {
                let path = t
                    .doc
                    .path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| String::from("还没有保存到文件"));
                (short_title(&t.doc.title()), path, t.doc.is_dirty())
            })
            .collect();
        let mut switch_to = None;
        let mut close = None;
        let mut add = false;
        ui.horizontal_top(|ui| {
            ui.add_space(4.0);
            for (i, (title, path, dirty)) in tabs.iter().enumerate() {
                let is_active = i == active;
                let color = if is_active { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
                let text = RichText::new(format!("{title}{}", if *dirty { " ●" } else { "" })).size(13.0).color(color);
                let fill = if is_active { tint } else { Color32::TRANSPARENT };
                let button = egui::Button::new(text).frame(false).fill(fill).min_size(egui::vec2(108.0, 24.0));
                let response = ui.add(button).on_hover_text(path.as_str());
                if is_active {
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(response.rect.left() + 4.0, response.rect.bottom()),
                        egui::pos2(response.rect.right() - 4.0, response.rect.bottom() + 2.0),
                    );
                    ui.painter().rect_filled(bar, egui::CornerRadius::ZERO, accent);
                }
                if response.clicked() {
                    switch_to = Some(i);
                }
                let close_button = ui
                    .add(egui::Button::new(RichText::new("×").size(13.0)).frame(false).min_size(egui::vec2(20.0, 24.0)))
                    .on_hover_text("关闭");
                if close_button.clicked() {
                    close = Some(i);
                }
                ui.add_space(2.0);
            }
            ui.add_space(6.0);
            if ui
                .add(egui::Button::new(RichText::new("+").size(15.0)).frame(false).min_size(egui::vec2(26.0, 24.0)))
                .on_hover_text("新建标签页（Ctrl+N）")
                .clicked()
            {
                add = true;
            }
        });
        if let Some(i) = switch_to {
            if i != self.active {
                self.active = i;
                self.search_stale = true;
                self.find_focus = false;
            }
        }
        if let Some(i) = close {
            self.close_tab(i);
        }
        if add {
            self.new_tab();
        }
    }

    pub(super) fn find_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let find_id = Id::unique("rumd-find-field");
        let replace_id = Id::unique("rumd-replace-field");
        let mut step = None;
        let mut replace_here = false;
        let mut replace_all = false;
        // 先把回车截下来：单行编辑框收到回车会交出焦点，那样就没法连着按回车逐个找
        let focused_now = ctx.memory(|m| m.focused());
        if focused_now == Some(find_id) {
            if ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter)) {
                step = Some(false);
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                step = Some(true);
            }
        } else if focused_now == Some(replace_id) && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            replace_here = true;
        }
        let hits = self.search.hits.len();
        let current = self.search.current;
        let count_text = match (hits, current) {
            (0, _) => String::from("无结果"),
            (n, Some(c)) => format!("{}/{}", (c + 1).min(n), n),
            (n, None) => format!("共 {n} 处"),
        };
        let mut case_sensitive = self.search.case_sensitive;
        let focus_now = self.find_focus;
        self.find_focus = false;
        let mut focused = false;
        let mut close = false;
        ui.horizontal_centered(|ui| {
            ui.add_space(8.0);
            ui.label("查找");
            let response = ui.add(
                TextEdit::singleline(&mut self.search.pattern)
                    .id(find_id)
                    .desired_width(220.0)
                    .hint_text("要查找的内容"),
            );
            if focus_now {
                response.request_focus();
            }
            if response.changed() {
                self.search_stale = true;
            }
            focused |= response.has_focus();
            if ui.small_button("↑").on_hover_text("上一个（Shift+Enter）").clicked() {
                step = Some(false);
            }
            if ui.small_button("↓").on_hover_text("下一个（Enter）").clicked() {
                step = Some(true);
            }
            ui.label(RichText::new(count_text.as_str()).small().weak());
            if ui.checkbox(&mut case_sensitive, "区分大小写").changed() {
                self.search_stale = true;
            }
            ui.separator();
            ui.label("替换");
            let response = ui.add(
                TextEdit::singleline(&mut self.replace).id(replace_id).desired_width(160.0).hint_text("替换成"),
            );
            focused |= response.has_focus();
            if ui.small_button("替换").on_hover_text("替换当前这一处").clicked() {
                replace_here = true;
            }
            if ui.small_button("全部").on_hover_text("替换全部").clicked() {
                replace_all = true;
            }
            if ui.small_button("关闭").on_hover_text("关闭查找栏（Esc）").clicked() {
                close = true;
            }
        });
        self.find_focused = focused;
        if case_sensitive != self.search.case_sensitive {
            self.search.case_sensitive = case_sensitive;
        }
        if close {
            self.find_open = false;
            return;
        }
        self.update_search();
        if let Some(forward) = step {
            let App { tabs, active, search, .. } = self;
            if let Some(t) = tabs.get_mut(*active) {
                search.step(forward);
                if let Some(range) = search.current_range() {
                    t.editor.select_bytes(&ctx, &t.doc, range.start, range.end);
                }
            }
        }
        let mut replaced = 0usize;
        if replace_here || replace_all {
            let App { tabs, active, search, replace, .. } = self;
            if let Some(t) = tabs.get_mut(*active) {
                if replace_all {
                    let (text, count) = search.replace_all(&t.doc.text, replace.as_str());
                    if count > 0 {
                        let caret = t.editor.caret_byte(&t.doc);
                        t.editor.replace_text(&ctx, &mut t.doc, text, caret);
                    }
                    replaced = count;
                } else if let Some(text) = search.replace_current(&t.doc.text, replace.as_str()) {
                    let caret = search.current_range().map_or(0, |r| r.start) + replace.len();
                    t.editor.replace_text(&ctx, &mut t.doc, text, caret);
                    replaced = 1;
                }
            }
        }
        if replaced > 0 {
            self.search_stale = true;
            if replace_all {
                self.toast(format!("替换了 {replaced} 处"));
            }
        }
    }

    pub(super) fn status_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut info = String::new();
        let mut source = false;
        if self.find_open {
            // 让查找栏的“第几个 / 共几个”跟着光标走
            if let Some(t) = self.active_tab() {
                let caret = t.editor.caret_byte(&t.doc);
                self.search.select_at(caret);
            }
        }
        if let Some(t) = self.active_tab() {
            let (line, col) = t.editor.caret_line_col(&t.doc);
            let (lines, chars, words) = super::counts(&t.doc.text);
            info = format!(
                "行 {line}，列 {col}    字数 {words}    字符 {chars}    行数 {lines}    {}",
                if t.doc.crlf { "CRLF" } else { "LF" }
            );
            source = t.editor.is_source_mode();
        }
        let theme = self.config.theme;
        let zoom = self.config.zoom;
        let mut toggle_source = false;
        let mut toggle_sidebar = false;
        ui.horizontal_centered(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new(info.as_str()).small());
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                ui.label(RichText::new(format!("{}%", (zoom * 100.0).round() as u32)).small());
                // 主题：点开列出全部配色预设
                egui::menu::MenuButton::new(theme.label()).ui(ui, |ui| {
                    ui.set_min_width(110.0);
                    for p in ThemePreset::all() {
                        let text = RichText::new(format!("● {}", p.label())).size(12.5).color(p.swatch());
                        if ui.button(text).clicked() && self.config.theme != *p {
                            self.config.theme = *p;
                            self.restyle(&ctx);
                        }
                    }
                });
                toggle_source = ui
                    .small_button(if source { "源码模式" } else { "所见即所得" })
                    .on_hover_text("切换编辑模式（Ctrl+/）")
                    .clicked();
                toggle_sidebar = ui.small_button("侧边栏").on_hover_text("显示 / 隐藏侧边栏").clicked();
            });
        });

        if toggle_source {
            let on = !source;
            self.set_source_mode(&ctx, on);
        }
        if toggle_sidebar {
            self.config.show_sidebar = !self.config.show_sidebar;
        }
    }

    pub(super) fn sidebar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let Some(tab) = self.active_tab() else { return };
        let caret = tab.editor.caret_byte(&tab.doc);
        let headings: Vec<(usize, u8, String)> = tab
            .doc
            .headings()
            .into_iter()
            .filter_map(|(id, level, text)| tab.doc.block(id).map(|b| (b.span.start, level, text)))
            .collect();
        let current = headings.iter().rposition(|(start, _, _)| *start <= caret);
        let mut jump = None;
        let mut hide = false;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(RichText::new("大纲").strong());
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                hide = ui.small_button("×").on_hover_text("隐藏侧边栏（Ctrl+\\）").clicked();
            });
        });
        ui.separator();
        egui::ScrollArea::vertical().id_salt("rumd-outline").auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(4.0);
            if headings.is_empty() {
                ui.label(RichText::new("文档里还没有标题").weak());
            }
            for (i, (start, level, text)) in headings.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.add_space(4.0 + (*level as f32 - 1.0).max(0.0) * 14.0);
                    let button = egui::Button::new(RichText::new(text.as_str()).size(13.0))
                        .selected(current == Some(i))
                        .frame(false)
                        .wrap_mode(TextWrapMode::Truncate);
                    if ui.add(button).on_hover_text(text.as_str()).clicked() {
                        jump = Some(*start);
                    }
                });
            }
            ui.add_space(8.0);
        });
        if hide {
            self.config.show_sidebar = false;
        }
        if let Some(byte) = jump {
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.editor.jump_to(&ctx, &t.doc, byte);
            }
        }
    }

    pub(super) fn editor_area(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.update_search();
        let active = self.active;
        let actions = {
            let App { tabs, palette, typography, images, search, config, stamp, .. } = self;
            match tabs.get_mut(active) {
                Some(tab) => {
                    let dir = tab.doc.dir();
                    let source_mode = tab.editor.is_source_mode();
                    let mut env = EditorEnv {
                        palette,
                        typography,
                        images,
                        search,
                        source_mode,
                        dir: dir.as_deref(),
                        stamp: stamp.as_str(),
                        image_dir_name: config.image_dir_name.as_str(),
                        max_width: None,
                    };
                    tab.editor.show(ui, &mut tab.doc, &mut env)
                }
                None => Vec::new(),
            }
        };
        for action in actions {
            self.handle_action(&ctx, action);
        }
    }
}

/// 标签页上显示的名字：太长就截短。
pub(crate) fn short_title(title: &str) -> String {
    let mut chars: Vec<char> = title.chars().collect();
    if chars.len() > 16 {
        chars.truncate(15);
        chars.push('…');
    }
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::short_title;

    #[test]
    fn long_titles_are_shortened() {
        assert_eq!(short_title("短名字.md"), "短名字.md");
        let long = "这是一个非常非常长的文档名字一二三四五六七八.md";
        let short = short_title(long);
        assert_eq!(short.chars().count(), 16);
        assert!(short.ends_with('…'));
        assert!(long.starts_with(short.trim_end_matches('…')));
    }
}