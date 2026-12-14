//! 对话框（模态）和屏幕下方的提示。

use std::time::Instant;

use egui::{Align2, Color32, Context, Id, Order, RichText, ViewportCommand};

use super::{App, Closing};

/// 弹出来要用户回答的问题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Dialog {
    /// 关掉标签页之前，它还有没保存的修改。参数是标签页编号
    Unsaved(usize),
    /// 退出之前，有文档还没保存
    UnsavedAll,
    /// 文件在磁盘上被别的程序改了，而这里也有没保存的修改。参数是标签页编号
    ChangedOutside(usize),
    /// 只需要点“知道了”的消息
    Message { title: String, text: String },
    /// 设置对话框
    Settings,
}

/// 用户在对话框里选了什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Save,
    Discard,
    Cancel,
    Reload,
    Keep,
}

impl App {
    pub(super) fn draw_dialog(&mut self, ctx: &Context) {
        let Some(dialog) = self.dialog.clone() else { return };
        let name = match &dialog {
            Dialog::Unsaved(id) | Dialog::ChangedOutside(id) => {
                self.tab(*id).map_or_else(|| String::from("这个文档"), |t| t.doc.title())
            }
            Dialog::UnsavedAll | Dialog::Settings => String::new(),
            Dialog::Message { title, .. } => title.clone(),
        };
        let mut answer = None;
        let response = egui::Modal::new(Id::unique("rumd-dialog")).show(ctx, |ui| {
            ui.set_min_width(400.0);
            ui.set_max_width(560.0);
            match &dialog {
                Dialog::Unsaved(_) => {
                    ui.heading("保存修改？");
                    ui.label(format!("“{name}”还有没保存的修改。关闭之前要保存吗？"));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("保存").clicked() {
                            answer = Some(Answer::Save);
                        }
                        if ui.button("不保存").clicked() {
                            answer = Some(Answer::Discard);
                        }
                        if ui.button("取消").clicked() {
                            answer = Some(Answer::Cancel);
                        }
                    });
                }
                Dialog::UnsavedAll => {
                    ui.heading("还有没保存的修改");
                    let count = self.dirty_count();
                    ui.label(format!("有 {count} 个文档还没保存。退出之前要全部保存吗？"));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("全部保存并退出").clicked() {
                            answer = Some(Answer::Save);
                        }
                        if ui.button("不保存，直接退出").clicked() {
                            answer = Some(Answer::Discard);
                        }
                        if ui.button("取消").clicked() {
                            answer = Some(Answer::Cancel);
                        }
                    });
                }
                Dialog::ChangedOutside(_) => {
                    ui.heading("文件被其它程序修改");
                    ui.label(format!("“{name}”在磁盘上的内容变了，而你这里也有没保存的修改。"));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("重新加载磁盘上的版本").clicked() {
                            answer = Some(Answer::Reload);
                        }
                        if ui.button("保留我的修改").clicked() {
                            answer = Some(Answer::Keep);
                        }
                    });
                    ui.label(RichText::new("重新加载会丢到这里还没保存的修改。").small().weak());
                }
                Dialog::Settings => {
                    ui.set_min_width(560.0);
                    ui.set_max_width(640.0);
                    self.settings_ui(ui);
                }
                Dialog::Message { text, .. } => {
                    ui.heading(name.as_str());
                    ui.add_space(6.0);
                    ui.label(text.as_str());
                    ui.add_space(10.0);
                    if ui.button("知道了").clicked() {
                        answer = Some(Answer::Cancel);
                    }
                }
            }
        });
        // 点空白处或按 Esc 等于取消
        if response.should_close() {
            self.dialog = None;
            return;
        }
        let Some(answer) = answer else { return };
        self.dialog = None;
        match (dialog, answer) {
            (Dialog::Unsaved(id), Answer::Save) => self.save_then(ctx, Closing::Tab(id)),
            (Dialog::Unsaved(id), Answer::Discard) => self.drop_tab(id),
            (Dialog::UnsavedAll, Answer::Save) => self.save_then(ctx, Closing::Quit),
            (Dialog::UnsavedAll, Answer::Discard) => self.quit(ctx),
            (Dialog::ChangedOutside(id), Answer::Reload) => self.reload_tab(ctx, id),
            (Dialog::ChangedOutside(id), Answer::Keep) => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.outside_seen = t.doc.mtime_on_disk();
                }
            }
            (_, _) => {}
        }
    }

    /// 关掉当前对话框（不做任何后续动作）。
    pub(super) fn close_dialog(&mut self) {
        self.dialog = None;
    }

    pub(super) fn draw_toast(&mut self, ctx: &Context) {
        let now = Instant::now();
        if self.toast.as_ref().is_some_and(|t| now >= t.until) {
            self.toast = None;
        }
        let Some(toast) = &self.toast else { return };
        let text = toast.text.as_str();
        egui::Area::new(Id::unique("rumd-toast"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_BOTTOM, egui::vec2(0.0, -56.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(Color32::from_black_alpha(230))
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new(text).color(Color32::WHITE));
                    });
            });
    }
}

/// 关窗口的命令：给想自己处理关闭的调用方用。
#[allow(dead_code)]
fn close_command() -> ViewportCommand {
    ViewportCommand::Close
}