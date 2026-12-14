//! 菜单栏。

use egui::Ui;

use super::dialogs::Dialog;
use super::App;
use crate::config::ThemePreset;
use crate::editor::Command;

impl App {
    pub(super) fn menu_bar(&mut self, ui: &mut Ui) {
        use egui::menu::{MenuBar, MenuButton};

        let ctx = ui.ctx().clone();
        MenuBar::new().ui(ui, |ui| {
            MenuButton::new("文件").ui(ui, |ui| self.menu_file(ui, &ctx));
            MenuButton::new("编辑").ui(ui, |ui| self.menu_edit(ui, &ctx));
            MenuButton::new("段落").ui(ui, |ui| self.menu_paragraph(ui, &ctx));
            MenuButton::new("视图").ui(ui, |ui| self.menu_view(ui, &ctx));
            MenuButton::new("帮助").ui(ui, |ui| self.menu_help(ui));
        });
    }

    fn menu_file(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let active = self.active;
        let has_tab = self.active_tab().is_some();
        if item(ui, "新建", "Ctrl+N").clicked() {
            self.new_tab();
        }
        if item(ui, "打开…", "Ctrl+O").clicked() {
            self.pick_open();
        }
        if item(ui, "打开文件夹…", "Ctrl+Shift+O").clicked() {
            self.pick_folder();
        }
        let recent = self.config.recent_files.clone();
        if !recent.is_empty() {
            egui::menu::SubMenuButton::new("打开最近").ui(ui, |ui| {
                for path in &recent {
                    let full = path.display().to_string();
                    if item(ui, &short_path(&full), "")
                        .on_hover_text(full.as_str())
                        .clicked()
                    {
                        self.open_paths(std::iter::once(path.clone()));
                    }
                }
                ui.separator();
                if ui.button("清空这个列表").clicked() {
                    self.config.recent_files.clear();
                }
            });
        }
        ui.separator();
        if item(ui, "保存", "Ctrl+S").clicked() {
            self.save_tab(active);
        }
        if item(ui, "另存为…", "Ctrl+Shift+S").clicked() {
            self.pick_save(self.active_tab().map_or(usize::MAX, |t| t.id));
        }
        ui.separator();
        if ui.add_enabled(has_tab, egui::Button::new("导出为 HTML…")).clicked() {
            self.pick_export(false);
        }
        if ui.add_enabled(has_tab, egui::Button::new("导出为 PDF…")).clicked() {
            self.pick_export(true);
        }
        ui.separator();
        if item(ui, "设置…", "Ctrl+,").clicked() {
            self.dialog = Some(Dialog::Settings);
            self.find_focus = false;
        }
        if ui.add_enabled(has_tab, egui::Button::new("关闭标签页")).clicked() {
            self.close_tab(active);
        }
        if ui.button("退出").clicked() {
            self.request_quit(ctx);
        }
    }

    fn menu_edit(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let (can_undo, can_redo, has_tab) = match self.active_tab() {
            Some(t) => (t.editor.can_undo(), t.editor.can_redo(), true),
            None => (false, false, false),
        };
        if ui.add_enabled(can_undo, egui::Button::new("撤销")).clicked() {
            self.undo(ctx);
        }
        if ui.add_enabled(can_redo, egui::Button::new("重做")).clicked() {
            self.redo(ctx);
        }
        ui.separator();
        if ui.add_enabled(has_tab, egui::Button::new("剪切")).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestCut);
        }
        if ui.add_enabled(has_tab, egui::Button::new("复制")).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestCopy);
        }
        if ui.add_enabled(has_tab, egui::Button::new("粘贴")).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        ui.separator();
        if item(ui, "查找和替换", "Ctrl+F").clicked() {
            self.find_open = true;
            self.find_focus = true;
        }
        if ui.add_enabled(has_tab, egui::Button::new("插入图片…")).clicked() {
            self.pick_image();
        }
    }

    fn menu_paragraph(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        for (label, level) in [
            ("标题 1", 1u8),
            ("标题 2", 2),
            ("标题 3", 3),
            ("标题 4", 4),
            ("标题 5", 5),
            ("标题 6", 6),
            ("正文", 0),
        ] {
            if ui.button(label).clicked() {
                self.run_command(ctx, Command::Heading(level));
            }
        }
        ui.separator();
        for (label, cmd) in [
            ("引用", Command::Quote),
            ("无序列表", Command::BulletList),
            ("有序列表", Command::OrderedList),
            ("任务列表", Command::TaskList),
        ] {
            if ui.button(label).clicked() {
                self.run_command(ctx, cmd);
            }
        }
        ui.separator();
        for (label, cmd) in [
            ("代码块", Command::CodeBlock),
            ("公式块", Command::Math),
            ("表格", Command::Table),
            ("分隔线", Command::Rule),
        ] {
            if ui.button(label).clicked() {
                self.run_command(ctx, cmd);
            }
        }
        ui.separator();
        for (label, cmd) in [
            ("加粗", Command::Bold),
            ("斜体", Command::Italic),
            ("行内代码", Command::Code),
            ("删除线", Command::Strike),
            ("链接", Command::Link),
        ] {
            if ui.button(label).clicked() {
                self.run_command(ctx, cmd);
            }
        }
    }

    fn menu_view(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let mut source = self.active_tab().is_some_and(|t| t.editor.is_source_mode());
        if ui.checkbox(&mut source, "源码模式").changed() {
            self.set_source_mode(ctx, source);
        }
        let mut sidebar = self.config.show_sidebar;
        if ui.checkbox(&mut sidebar, "侧边栏（大纲）").changed() {
            self.config.show_sidebar = sidebar;
        }
        let mut find = self.find_open;
        if ui.checkbox(&mut find, "查找和替换").changed() {
            self.find_open = find;
            self.find_focus = find;
        }
        ui.separator();
        ui.label("主题");
        let mut theme = self.config.theme;
        ui.horizontal_wrapped(|ui| {
            for p in ThemePreset::all() {
                ui.selectable_value(&mut theme, *p, p.label());
            }
        });
        if theme != self.config.theme {
            self.config.theme = theme;
            self.restyle(ctx);
        }
        ui.separator();
        ui.label("字号");
        let mut size = self.config.font_size;
        if ui.add(egui::Slider::new(&mut size, 12.0..=28.0).integer()).changed() {
            self.config.font_size = size;
            self.restyle(ctx);
        }
        ui.separator();
        if ui.button("放大").clicked() {
            self.set_zoom(ctx, self.config.zoom * 1.1);
        }
        if ui.button("缩小").clicked() {
            self.set_zoom(ctx, self.config.zoom / 1.1);
        }
        if ui.button("恢复 100%").clicked() {
            self.set_zoom(ctx, 1.0);
        }
    }

    fn menu_help(&mut self, ui: &mut Ui) {
        if ui.button("快捷键").clicked() {
            self.dialog = Some(Dialog::Message { title: String::from("快捷键"), text: String::from(SHORTCUTS) });
        }
        ui.separator();
        // 已经按当前路径登记过就不再显示成可点的动作，免得用户以为还没生效
        let registered = crate::assoc::is_registered();
        let register_button = ui.add_enabled(
            !registered,
            egui::Button::new(if registered { "rumd 已登记为 .md 的打开方式 ✓" } else { "把 rumd 设为 .md 的打开方式…" }),
        );
        if register_button.clicked() {
            let result = crate::assoc::register();
            self.dialog = Some(match result {
                Ok(()) => Dialog::Message {
                    title: String::from("已登记"),
                    text: String::from(
                        "rumd 已登记为 .md 的候选打开方式。\n\n最后一步要你在资源管理器里确认一次：\n右键任意 .md 文件 → 打开方式 → 选择其他应用 → rumd（可勾选“始终”）。\n\n也可以打开 Windows 设置 → 应用 → 默认应用，按扩展名 .md 选择 rumd。",
                    ),
                },
                Err(e) => Dialog::Message { title: String::from("登记失败"), text: e },
            });
        }
        if ui.button("打开 Windows 默认应用设置").clicked() {
            let _ = open::that("ms-settings:defaultapps");
        }
        ui.separator();
        if ui.button("关于 rumd").clicked() {
            self.dialog = Some(Dialog::Message {
                title: String::from("关于 rumd"),
                text: format!(
                    "rumd {}\n\n纯 Rust 编写的所见即所得 Markdown 编辑器。\n界面用 egui，Markdown 解析用 pulldown-cmark，导出 PDF 用系统自带的 Edge 无头打印。",
                    env!("CARGO_PKG_VERSION")
                ),
            });
        }
    }
}

/// 菜单项：名字在左、快捷键提示在右。返回名字那个按钮的响应。
fn item(ui: &mut Ui, label: &str, hint: &str) -> egui::Response {
    ui.horizontal(|ui| {
        let response = ui.button(label);
        if !hint.is_empty() {
            ui.add_space(18.0);
            ui.label(egui::RichText::new(hint).small().weak());
        }
        response
    })
    .inner
}

/// 最近文件列表里用的短名字：太长的路径只留结尾。
fn short_path(path: &str) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= 44 {
        return path.to_owned();
    }
    let tail: String = chars[chars.len() - 40..].iter().collect();
    format!("…{tail}")
}

pub(super) const SHORTCUTS: &str = "\
文件
　Ctrl+N　新建　　　Ctrl+O　打开
　Ctrl+Shift+O　打开文件夹（文件树的根目录）
　Ctrl+S　保存　　　Ctrl+Shift+S　另存为
　Ctrl+W　关闭标签页　　Ctrl+Tab　切换标签页

编辑
　Ctrl+Z / Ctrl+Y　撤销 / 重做
　Ctrl+F　查找和替换
　Ctrl+B / Ctrl+I　加粗 / 斜体
　Ctrl+K　插入链接

段落
　Ctrl+1 … Ctrl+6　标题一 … 标题六
　Ctrl+0　正文

视图
　Ctrl+,　设置
　Ctrl+/　源码模式
　Ctrl+\\　侧边栏
　Ctrl+= / Ctrl+-　放大 / 缩小
　Esc　关闭查找栏 / 取消对话框";