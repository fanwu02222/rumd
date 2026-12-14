//! 设置对话框：把散在各处的设置归到一处（外观、编辑、文件关联、关于）。
//!
//! 它是 [`super::dialogs::Dialog::Settings`] 的内容，模态 / 关闭逻辑都在 `draw_dialog` 里。

use egui::{Layout, RichText, Ui};

use super::App;
use crate::config::ThemePreset;

/// 设置对话框左侧的分类。顺序就是显示顺序。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsPage {
    #[default]
    Appearance,
    Editing,
    FileAssociation,
    About,
}

impl SettingsPage {
    const ALL: [SettingsPage; 4] =
        [SettingsPage::Appearance, SettingsPage::Editing, SettingsPage::FileAssociation, SettingsPage::About];

    fn title(self) -> &'static str {
        match self {
            SettingsPage::Appearance => "外观",
            SettingsPage::Editing => "编辑",
            SettingsPage::FileAssociation => "文件关联",
            SettingsPage::About => "关于",
        }
    }
}

impl App {
    /// 画设置对话框的内容。调用方（`draw_dialog`）已经建好了模态框。
    pub(super) fn settings_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut page = self.settings_page;
        let mut close = false;
        // 右上角的关闭按钮，和下面每个分类底部的“完成”用的是同一个动作
        ui.horizontal(|ui| {
            ui.heading("设置");
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("关闭").clicked() {
                    close = true;
                }
            });
        });
        ui.separator();
        ui.horizontal_top(|ui| {
            // 左边：分类列表
            ui.vertical(|ui| {
                ui.set_width(110.0);
                ui.add_space(4.0);
                for p in SettingsPage::ALL {
                    if ui.selectable_label(page == p, p.title()).clicked() {
                        page = p;
                    }
                }
            });
            ui.separator();
            // 右边：当前分类的内容
            ui.vertical(|ui| {
                ui.set_min_width(380.0);
                ui.set_max_width(460.0);
                ui.add_space(4.0);
                ui.label(RichText::new(page.title()).strong());
                ui.add_space(6.0);
                match page {
                    SettingsPage::Appearance => self.settings_appearance(ui, &ctx),
                    SettingsPage::Editing => self.settings_editing(ui),
                    SettingsPage::FileAssociation => self.settings_file_association(ui),
                    SettingsPage::About => self.settings_about(ui),
                }
                ui.add_space(10.0);
                if ui.button("完成").clicked() {
                    close = true;
                }
            });
        });
        self.settings_page = page;
        if close {
            self.close_dialog();
        }
    }

    /// 外观：主题、字号、缩放。改了立刻生效，关对话框时统一保存。
    fn settings_appearance(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        ui.label("主题");
        let mut theme = self.config.theme;
        ui.horizontal_wrapped(|ui| {
            for p in ThemePreset::all() {
                let text = RichText::new(format!("● {}", p.label())).color(p.swatch());
                ui.selectable_value(&mut theme, *p, text);
            }
        });
        if theme != self.config.theme {
            self.config.theme = theme;
            self.restyle(ctx);
        }
        ui.add_space(8.0);
        ui.label("正文字号");
        let mut size = self.config.font_size;
        ui.horizontal(|ui| {
            if ui.add(egui::Slider::new(&mut size, 12.0..=28.0).integer()).changed() && size != self.config.font_size {
                self.config.font_size = size;
                self.restyle(ctx);
            }
            ui.label(RichText::new(format!("{size} px")).small().weak());
        });
        ui.add_space(8.0);
        ui.label("界面缩放");
        let zoom = self.config.zoom;
        ui.horizontal(|ui| {
            if ui.small_button("缩小").clicked() {
                self.set_zoom(ctx, zoom / 1.1);
            }
            ui.label(RichText::new(format!("{:.0}%", zoom * 100.0)).small());
            if ui.small_button("放大").clicked() {
                self.set_zoom(ctx, zoom * 1.1);
            }
            if ui.small_button("恢复 100%").clicked() {
                self.set_zoom(ctx, 1.0);
            }
        });
        ui.add_space(8.0);
        if ui.button("恢复默认外观").clicked() {
            self.config.theme = ThemePreset::default();
            self.config.font_size = 16.0;
            self.restyle(ctx);
            self.set_zoom(ctx, 1.0);
        }
    }

    /// 编辑：粘贴 / 拖入图片时保存到的目录名。
    fn settings_editing(&mut self, ui: &mut Ui) {
        ui.label("粘贴或拖入的图片保存到文档旁边的哪个目录");
        let mut name = self.config.image_dir_name.clone();
        let response = ui.add(egui::TextEdit::singleline(&mut name).desired_width(220.0));
        if response.changed() {
            self.config.image_dir_name = name;
        }
        ui.label(RichText::new("相对于每个 .md 文件所在的目录；目录不存在会自动创建。").small().weak());
    }

    /// 文件关联：和帮助菜单里的两项是同一件事，这里只是多了说明。
    fn settings_file_association(&mut self, ui: &mut Ui) {
        let registered = crate::assoc::is_registered();
        let mut do_register = false;
        let mut open_settings = false;
        ui.label(if registered {
            "rumd 已经按当前路径登记为 .md 的候选打开方式。"
        } else {
            "把 rumd 登记为 .md 的候选打开方式（只写当前用户的注册表，不需要管理员）。"
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!registered, egui::Button::new(if registered { "已登记 ✓" } else { "登记" })).clicked() {
                do_register = true;
            }
            if ui.button("打开 Windows 默认应用设置").clicked() {
                open_settings = true;
            }
        });
        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "登记之后还要在资源管理器里确认一次：右键任意 .md 文件 → 打开方式 → 选择其他应用 → rumd（可勾选“始终”）。\n\
                 让 .md 文件显示 rumd 的图标：把 rumd.ico 和 rumd.exe 放在同一目录。",
            )
            .small()
            .weak(),
        );
        if open_settings {
            let _ = open::that("ms-settings:defaultapps");
        }
        if do_register {
            // 结果用消息对话框告诉用户；先把设置对话框关掉，免得两个模态叠在一起
            let result = crate::assoc::register();
            self.close_dialog();
            self.dialog = Some(match result {
                Ok(()) => super::dialogs::Dialog::Message {
                    title: String::from("已登记"),
                    text: String::from(
                        "rumd 已登记为 .md 的候选打开方式。\n\n最后一步要你在资源管理器里确认一次：\n右键任意 .md 文件 → 打开方式 → 选择其他应用 → rumd（可勾选“始终”）。",
                    ),
                },
                Err(e) => super::dialogs::Dialog::Message { title: String::from("登记失败"), text: e },
            });
        }
    }

    /// 关于：版本、项目主页、快捷键入口。
    fn settings_about(&mut self, ui: &mut Ui) {
        ui.label(RichText::new(format!("rumd {}", env!("CARGO_PKG_VERSION"))).strong());
        ui.label("纯 Rust 编写的所见即所得 Markdown 编辑器。");
        ui.add_space(6.0);
        ui.label("项目主页：");
        if ui.link("github.com/fanwu02222/rumd").clicked() {
            let _ = open::that("https://github.com/fanwu02222/rumd");
        }
        ui.add_space(6.0);
        if ui.button("查看快捷键").clicked() {
            self.close_dialog();
            self.dialog = Some(super::dialogs::Dialog::Message {
                title: String::from("快捷键"),
                text: String::from(super::menus::SHORTCUTS),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SettingsPage;

    #[test]
    fn every_page_has_a_distinct_title() {
        let titles: Vec<&str> = SettingsPage::ALL.iter().map(|p| p.title()).collect();
        assert_eq!(titles, ["外观", "编辑", "文件关联", "关于"]);
    }

    #[test]
    fn opens_on_appearance() {
        assert_eq!(SettingsPage::default(), SettingsPage::Appearance);
    }
}
