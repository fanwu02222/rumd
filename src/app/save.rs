//! 保存，以及“先保存再关闭”的流程。
//!
//! 写盘在后台线程里做，界面不会卡。主线程交出去的是“当时的内容”和版本号；回来时版本号还
//! 对得上，才把文档标记成已保存。

use std::path::PathBuf;

use egui::Context;

use super::{App, Closing, Job};
use crate::document::Document;

impl App {
    /// 保存一个标签页。还没有路径的先弹出“另存为”。
    pub(super) fn save_tab(&mut self, index: usize) {
        let Some(t) = self.tabs.get(index) else { return };
        let (id, path) = (t.id, t.doc.path.clone());
        match path {
            Some(path) => self.write_tab(id, path),
            None => self.pick_save(id),
        }
    }

    /// 把标签页当前的内容交给后台线程写盘。期间可以继续编辑。
    pub(super) fn write_tab(&mut self, id: usize, path: PathBuf) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        t.doc.path = Some(path.clone());
        let (text, crlf, version) = (t.doc.text.clone(), t.doc.crlf, t.doc.version);
        self.saving.push(id);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result =
                Document::write_to(&text, &path, crlf).map_err(|e| format!("{}：{e}", path.display()));
            let _ = tx.send(Job::Saved(id, version, path, result));
        });
    }

    /// 先把该保存的都保存了，再做 `closing`。
    pub(super) fn save_then(&mut self, ctx: &Context, closing: Closing) {
        self.closing = Some(closing);
        self.save_rounds = 0;
        let mut queue = self.dirty_tabs();
        if let Closing::Tab(id) = closing {
            queue.retain(|t| *t == id);
        }
        self.save_queue = queue;
        self.pump_saves(ctx);
    }

    /// 推进“先保存再关闭”：文件对话框一次只开一个，一次也只等一个写盘结果。
    pub(super) fn pump_saves(&mut self, ctx: &Context) {
        if self.closing.is_none() {
            self.save_queue.clear();
            return;
        }
        if self.pickers > 0 {
            return;
        }
        while let Some(id) = self.save_queue.pop() {
            let Some(t) = self.tabs.iter().find(|t| t.id == id) else { continue };
            if !t.doc.is_dirty() {
                continue;
            }
            match t.doc.path.clone() {
                Some(path) => self.write_tab(id, path),
                None => {
                    self.pick_save(id);
                    return;
                }
            }
        }
        if self.saving.is_empty() {
            self.finish_closing(ctx);
        }
    }

    /// 没有要保存的了，看看能不能关。
    fn finish_closing(&mut self, ctx: &Context) {
        let Some(closing) = self.closing else { return };
        let mut left = self.dirty_tabs();
        if let Closing::Tab(id) = closing {
            left.retain(|t| *t == id);
        }
        if !left.is_empty() {
            // 保存的时候用户又在改：再存一轮，最多三轮
            self.save_rounds += 1;
            if self.save_rounds <= 3 {
                self.save_queue = left;
                self.pump_saves(ctx);
            } else {
                self.toast("保存期间文档又有修改，这次先不关闭");
                self.abort_closing();
            }
            return;
        }
        self.closing = None;
        match closing {
            Closing::Tab(id) => self.drop_tab(id),
            Closing::Quit => self.quit(ctx),
        }
    }

    /// 取消“先保存再关闭”，一切都保持打开。
    pub(super) fn abort_closing(&mut self) {
        self.closing = None;
        self.save_queue.clear();
        self.save_rounds = 0;
    }
}