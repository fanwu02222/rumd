//! 文件对话框、导出、插入图片，以及后台线程结果的接收。
//!
//! rfd 的文件对话框是阻塞的，所以一律在后台线程里弹；结果通过 channel 送回来。

use std::path::{Path, PathBuf};

use egui::Context;

use super::{App, Job, dialogs::Dialog};

impl App {
    /// 已经有文件对话框开着就不再开第二个（它们会叠在一起）。返回 false 表示这次不弹。
    pub(super) fn begin_pick(&mut self) -> bool {
        if self.pickers > 0 {
            return false;
        }
        self.pickers += 1;
        true
    }

    pub(super) fn end_pick(&mut self) {
        self.pickers = self.pickers.saturating_sub(1);
    }

    pub(super) fn pick_open(&mut self) {
        if !self.begin_pick() {
            return;
        }
        let tx = self.tx.clone();
        let dir = self.active_dir();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .add_filter("Markdown", &["md", "markdown", "txt"])
                .add_filter("所有文件", &["*"])
                .set_title("打开文件");
            if let Some(dir) = dir {
                dialog = dialog.set_directory(dir);
            }
            let _ = tx.send(Job::PickedOpen(dialog.pick_files().unwrap_or_default()));
        });
    }

    /// 选一个文件夹当文件树的根目录。
    pub(super) fn pick_folder(&mut self) {
        if !self.begin_pick() {
            return;
        }
        let tx = self.tx.clone();
        let dir = self.active_dir();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title("打开文件夹");
            if let Some(dir) = dir {
                dialog = dialog.set_directory(dir);
            }
            let _ = tx.send(Job::PickedOpen(dialog.pick_folder().into_iter().collect()));
        });
    }

    pub(super) fn pick_save(&mut self, id: usize) {
        if !self.begin_pick() {
            return;
        }
        let Some(t) = self.tab(id) else {
            self.end_pick();
            return;
        };
        let dir = t.doc.dir();
        let name = match &t.doc.path {
            Some(p) => p.file_name().map_or_else(|| "未命名.md".to_owned(), |n| n.to_string_lossy().into_owned()),
            None => "未命名.md".to_owned(),
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .add_filter("Markdown", &["md", "markdown"])
                .add_filter("所有文件", &["*"])
                .set_file_name(name)
                .set_title("另存为");
            if let Some(dir) = dir {
                dialog = dialog.set_directory(dir);
            }
            let _ = tx.send(Job::PickedSave(dialog.save_file(), id));
        });
    }

    pub(super) fn pick_export(&mut self, pdf: bool) {
        if !self.begin_pick() {
            return;
        }
        let Some(t) = self.active_tab() else {
            self.end_pick();
            return;
        };
        let id = t.id;
        let dir = t.doc.dir();
        let stem = t
            .doc
            .path
            .as_deref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名".to_owned());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title(if pdf { "导出 PDF" } else { "导出 HTML" });
            if pdf {
                dialog = dialog.add_filter("PDF 文件", &["pdf"]).set_file_name(format!("{stem}.pdf"));
            } else {
                dialog = dialog.add_filter("网页", &["html", "htm"]).set_file_name(format!("{stem}.html"));
            }
            if let Some(dir) = dir {
                dialog = dialog.set_directory(dir);
            }
            let _ = tx.send(Job::PickedExport(dialog.save_file(), pdf, id));
        });
    }

    pub(super) fn pick_image(&mut self) {
        if !self.begin_pick() {
            return;
        }
        let tx = self.tx.clone();
        let dir = self.active_dir();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .add_filter("图片", &["png", "jpg", "jpeg", "gif", "webp", "bmp"])
                .set_title("插入图片");
            if let Some(dir) = dir {
                dialog = dialog.set_directory(dir);
            }
            let _ = tx.send(Job::PickedImage(dialog.pick_file()));
        });
    }

    fn run_export(&self, id: usize, target: PathBuf, pdf: bool) {
        let Some(t) = self.tab(id) else { return };
        let tx = self.tx.clone();
        let markdown = t.doc.text.clone();
        let title = t.doc.title();
        let dir = t.doc.dir();
        let theme = self.config.theme;
        std::thread::spawn(move || {
            let opts = crate::export::Options { title, theme, embed_images: true, dir };
            let result = if pdf {
                crate::export::pdf(&markdown, &opts, &target).map(|()| target.clone())
            } else {
                std::fs::write(&target, crate::export::html(&markdown, &opts))
                    .map(|()| target.clone())
                    .map_err(|e| format!("无法写入 {}：{e}", target.display()))
            };
            let _ = tx.send(Job::Exported(result));
        });
    }

    /// 收取后台线程做完的事。
    pub(super) fn poll_jobs(&mut self, ctx: &Context) {
        loop {
            let job = match self.jobs.try_recv() {
                Ok(job) => job,
                Err(_) => break,
            };
            match job {
                Job::PickedOpen(paths) => {
                    self.end_pick();
                    self.open_paths(paths);
                }
                Job::TreeListed(dir, listed) => self.tree_listed(dir, listed),
                Job::TreeTrashed(path, result) => self.tree_trashed(path, result),
                Job::PickedSave(picked, id) => {
                    self.end_pick();
                    match picked {
                        Some(path) => self.write_tab(id, with_md_extension(path)),
                        None => self.abort_closing(),
                    }
                    self.pump_saves(ctx);
                }
                Job::PickedExport(picked, pdf, id) => {
                    self.end_pick();
                    let Some(mut path) = picked else { continue };
                    if path.extension().is_none_or(|e| e.is_empty()) {
                        path.set_extension(if pdf { "pdf" } else { "html" });
                    }
                    self.toast(if pdf { "正在生成 PDF…" } else { "正在导出…" });
                    self.run_export(id, path, pdf);
                }
                Job::PickedImage(picked) => {
                    self.end_pick();
                    if let Some(path) = picked {
                        self.insert_image(ctx, &path);
                    }
                }
                Job::Saved(id, version, path, result) => {
                    self.saving.retain(|t| *t != id);
                    match result {
                        Ok(mtime) => {
                            let clean = self.tabs.iter_mut().find(|t| t.id == id).is_some_and(|t| {
                                t.outside_seen = None;
                                t.doc.mark_saved(version, mtime)
                            });
                            self.config.push_recent(&path, 12);
                            if !clean && self.tab(id).is_some() {
                                self.toast("保存期间文档又有修改，标题上的圆点会保留；再按一次 Ctrl+S 即可");
                            }
                        }
                        Err(e) => {
                            log::error!("保存失败：{e}");
                            self.toast(format!("保存失败：{e}"));
                            self.abort_closing();
                        }
                    }
                    self.pump_saves(ctx);
                }
                Job::Exported(Ok(path)) => {
                    log::info!("已导出：{}", path.display());
                    self.toast(format!("已导出到 {}", path.display()));
                }
                Job::Exported(Err(e)) => {
                    log::error!("导出失败：{e}");
                    self.dialog = Some(Dialog::Message { title: String::from("导出失败"), text: e });
                }
            }
        }
    }

    fn insert_image(&mut self, ctx: &Context, path: &Path) {
        let dir_name = self.config.image_dir_name.clone();
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let imported = crate::images::import_file(path, t.doc.dir().as_deref(), &dir_name);
        match imported {
            Ok(markdown) => {
                if !t.editor.insert_image(ctx, &mut t.doc, &markdown) {
                    self.toast("先把光标放到要插入图片的位置");
                }
            }
            Err(e) => {
                log::error!("插入图片失败：{e}");
                self.toast(format!("插入图片失败：{e}"));
            }
        }
    }
}
/// 存成 Markdown 时补上 `.md` 扩展名：只写了名字（或写成“名字.”）也不会存成没有扩展名的文件。
/// 用户自己写了别的扩展名（哪怕是大写的 `.MD`）就照原样保留。
pub(super) fn with_md_extension(mut path: PathBuf) -> PathBuf {
    if path.extension().is_none_or(|e| e.is_empty()) {
        path.set_extension("md");
    }
    path
}

#[cfg(test)]
mod tests {
    use super::with_md_extension;
    use std::path::PathBuf;

    #[test]
    fn markdown_extension_is_added_when_missing() {
        assert_eq!(with_md_extension(PathBuf::from("笔记")), PathBuf::from("笔记.md"));
        assert_eq!(with_md_extension(PathBuf::from("笔记.")), PathBuf::from("笔记.md"));
        assert_eq!(with_md_extension(PathBuf::from("notes")), PathBuf::from("notes.md"));
        assert_eq!(with_md_extension(PathBuf::from(r"C:\a\b\笔记")), PathBuf::from(r"C:\a\b\笔记.md"));
        // 用户自己写了扩展名就不动
        assert_eq!(with_md_extension(PathBuf::from("笔记.txt")), PathBuf::from("笔记.txt"));
        assert_eq!(with_md_extension(PathBuf::from("笔记.MD")), PathBuf::from("笔记.MD"));
        assert_eq!(with_md_extension(PathBuf::from("笔记.md")), PathBuf::from("笔记.md"));
    }
}
