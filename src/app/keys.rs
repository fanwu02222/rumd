//! 应用一级的快捷键，以及文档链接、外部修改这些“打开 / 重新加载”的事。

use std::path::{Path, PathBuf};

use egui::{Context, Key, Modifiers, ViewportCommand};

use super::App;
use crate::editor::{Action, Command};

impl App {
    /// 窗口级的快捷键。放在编辑器之前处理，所以编辑器看不到这些按键。
    pub(super) fn global_keys(&mut self, ctx: &Context) {
        // 点了窗口的关闭按钮：有没保存的就先问
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.request_quit(ctx);
            return;
        }
        if self.dialog.is_some() || ctx.any_popup_open() {
            return;
        }
        let cmd = Modifiers::COMMAND;
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        if pressed(cmd, Key::S) {
            self.save_tab(self.active);
        }
        if pressed(cmd | Modifiers::SHIFT, Key::S) {
            self.pick_save(self.active_tab().map_or(usize::MAX, |t| t.id));
        }
        if pressed(cmd, Key::O) {
            self.pick_open();
        }
        if pressed(cmd | Modifiers::SHIFT, Key::O) {
            self.pick_folder();
        }
        if pressed(cmd, Key::N) {
            self.new_tab();
        }
        if pressed(cmd, Key::W) {
            self.close_tab(self.active);
            if self.tabs.is_empty() {
                self.quit(ctx);
            }
        }
        if pressed(cmd, Key::F) {
            self.find_open = true;
            self.find_focus = true;
        }
        if self.find_open && pressed(Modifiers::NONE, Key::Escape) {
            self.find_open = false;
        }
        if pressed(cmd, Key::Comma) {
            self.dialog = Some(super::dialogs::Dialog::Settings);
            self.find_focus = false;
        }
        if pressed(cmd, Key::Slash) {
            let on = !self.active_tab().is_some_and(|t| t.editor.is_source_mode());
            self.set_source_mode(ctx, on);
        }
        if pressed(cmd, Key::Backslash) {
            self.config.show_sidebar = !self.config.show_sidebar;
        }
        let zoom_in = pressed(cmd, Key::Plus)
            || pressed(cmd | Modifiers::SHIFT, Key::Plus)
            || pressed(cmd, Key::Equals);
        if zoom_in {
            self.set_zoom(ctx, self.config.zoom * 1.1);
        }
        if pressed(cmd, Key::Minus) {
            self.set_zoom(ctx, self.config.zoom / 1.1);
        }
        if self.tabs.len() > 1 {
            if pressed(cmd, Key::Tab) {
                self.active = (self.active + 1) % self.tabs.len();
                self.search_stale = true;
                self.find_focus = false;
            }
            if pressed(cmd | Modifiers::SHIFT, Key::Tab) {
                self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
                self.search_stale = true;
                self.find_focus = false;
            }
        }
    }

    pub(super) fn set_zoom(&mut self, ctx: &Context, zoom: f32) {
        self.config.zoom = (zoom.clamp(0.5, 3.0) * 100.0).round() / 100.0;
        ctx.set_zoom_factor(self.config.zoom);
    }

    /// 切换源码模式 / 所见即所得。两种模式共用撤销历史和光标位置。
    pub(super) fn set_source_mode(&mut self, ctx: &Context, on: bool) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.editor.set_source_mode(ctx, &t.doc, on);
            self.search_stale = true;
        }
    }

    /// 主题或字号变了：重新取调色板，编辑器的排版缓存全部作废。
    pub(super) fn restyle(&mut self, ctx: &Context) {
        self.typography = crate::theme::Typography::new(self.config.font_size);
        self.palette = crate::theme::apply(ctx, self.config.theme, &self.typography);
        ctx.set_zoom_factor(self.config.zoom);
        for t in &mut self.tabs {
            t.editor.invalidate();
        }
    }

    pub(super) fn run_command(&mut self, ctx: &Context, cmd: Command) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.editor.run_command(ctx, &mut t.doc, cmd);
            self.search_stale = true;
        }
    }

    pub(super) fn undo(&mut self, ctx: &Context) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.editor.undo(ctx, &mut t.doc);
            self.search_stale = true;
        }
    }

    pub(super) fn redo(&mut self, ctx: &Context) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.editor.redo(ctx, &mut t.doc);
            self.search_stale = true;
        }
    }

    /// 让查找高亮跟上正文和查找条件。查找栏关着的时候不留高亮。
    pub(super) fn update_search(&mut self) {
        if !self.find_open || self.search.pattern.is_empty() {
            if !self.search.hits.is_empty() {
                self.search.hits.clear();
                self.search.current = None;
            }
            self.searched = None;
            self.search_stale = false;
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let key = (tab.id, tab.doc.version);
        if self.search_stale || self.searched != Some(key) {
            let anchor = tab.editor.caret_byte(&tab.doc);
            self.search.run(&tab.doc.text, anchor);
            self.searched = Some(key);
            self.search_stale = false;
        }
    }

    /// 编辑器里点了链接、拖进文件、要求插图之类。
    pub(super) fn handle_action(&mut self, _ctx: &Context, action: Action) {
        match action {
            Action::OpenUrl(url) => self.open_link(&url),
            Action::OpenFile(path) => self.open_paths(std::iter::once(path)),
            Action::PickImage => self.pick_image(),
            Action::Notify(text) => self.toast(text),
        }
    }

    /// 打开文档里的链接：网页交给浏览器；本地文件只打开常见的文档和图片类型，
    /// 免得一篇从网上下载的文档写着 `file:///…/x.exe` 就替用户把它运行了。
    fn open_link(&mut self, url: &str) {
        let opened = match check_link(url) {
            Ok(Link::Web) => open::that_detached(url).map_err(|e| format!("打不开链接：{e}")),
            Ok(Link::File(raw)) => {
                let path = PathBuf::from(crate::export::percent_decode(raw.as_str()));
                let full = if path.is_absolute() {
                    path
                } else {
                    match self.active_dir() {
                        Some(dir) => dir.join(path),
                        None => path,
                    }
                };
                if is_markdown(&full) {
                    self.open_paths(std::iter::once(full));
                    return;
                }
                open::that_detached(&full).map_err(|e| format!("打不开 {}：{e}", full.display()))
            }
            Err(reason) => Err(reason),
        };
        if let Err(e) = opened {
            log::warn!("{e}（链接：{url}）");
            self.toast(e);
        }
    }

    /// 放弃编辑器里的内容，用磁盘上的文件替换。光标尽量留在原来的位置。
    pub(super) fn reload_tab(&mut self, ctx: &Context, id: usize) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        let caret = t.editor.caret_byte(&t.doc);
        match t.doc.reload() {
            Ok(()) => {
                t.editor.reset_at(ctx, &t.doc, caret);
                t.outside_seen = None;
                self.search_stale = true;
            }
            Err(e) => {
                log::warn!("重新加载失败：{e}");
                self.toast(format!("重新加载失败：{e}"));
            }
        }
    }

    /// 文件在磁盘上被别的程序改了：没改过就自动重新加载，改过就问。
    pub(super) fn watch_files(&mut self, ctx: &Context) {
        if self.dialog.is_some() {
            return;
        }
        let Some(t) = self.tabs.get(self.active) else { return };
        if !t.doc.changed_on_disk() {
            return;
        }
        let mtime = t.doc.mtime_on_disk();
        if t.outside_seen == mtime {
            // 用户选了“保留我的修改”，文件没再变，就不再问
            return;
        }
        let id = t.id;
        let dirty = t.doc.is_dirty();
        let caret = t.editor.caret_byte(&t.doc);
        if dirty {
            self.dialog = Some(super::dialogs::Dialog::ChangedOutside(id));
            return;
        }
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else { return };
        match t.doc.reload() {
            Ok(()) => {
                t.editor.reset_at(ctx, &t.doc, caret);
                let title = t.doc.title();
                self.toast(format!("{title} 在磁盘上被修改，已重新加载"));
            }
            Err(e) => {
                log::warn!("重新加载失败：{e}");
                t.outside_seen = mtime;
            }
        }
    }

    /// 点了菜单、标签栏、侧边栏之后，把键盘焦点收回编辑器（弹窗和查找框除外）。
    pub(super) fn reclaim_focus(&mut self, ctx: &Context) {
        if self.dialog.is_some() || self.find_focused || ctx.any_popup_open() {
            return;
        }
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.editor.refocus(ctx);
        }
    }
}

/// 打开本地链接时允许的文件类型：文档、图片、数据。
const OPENABLE: &[&str] = &[
    "md", "markdown", "mdx", "mkd", "txt", "text", "pdf", "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "svg",
    "csv", "json", "xml", "yaml", "yml", "log",
];

/// 链接的去向。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    /// 网页或邮箱地址，交给系统默认的浏览器
    Web,
    /// 本地文件的路径（文档里写的原样，可能是相对路径、可能带百分号转义）
    File(String),
}

/// 判断一个链接能不能替用户打开。`Err` 里是拒绝的原因。
pub(crate) fn check_link(url: &str) -> Result<Link, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("链接地址是空的".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(at) = lower.find(':') {
        let head = &lower[..at];
        // 单字母是 Windows 的盘符（C:\…），不是协议名
        let is_drive = at == 1 && head.as_bytes()[0].is_ascii_alphabetic();
        let is_scheme = !is_drive && head.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if is_scheme {
            return match head {
                "http" | "https" | "mailto" => Ok(Link::Web),
                _ => Err(format!("出于安全考虑，不打开“{head}:”开头的链接")),
            };
        }
    }
    if trimmed.starts_with('#') {
        return Err("暂不支持跳转到文内锚点".to_owned());
    }
    if trimmed.starts_with("//") || trimmed.starts_with(r"\\") {
        return Err("出于安全考虑，不打开网络路径".to_owned());
    }
    let path_part = trimmed.split(['#', '?']).next().unwrap_or_default().trim();
    let ext = Path::new(path_part).extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    if OPENABLE.contains(&ext.as_str()) {
        Ok(Link::File(trimmed.to_owned()))
    } else if ext.is_empty() {
        Err("出于安全考虑，不打开没有扩展名的本地链接".to_owned())
    } else {
        Err(format!("出于安全考虑，不打开 .{ext} 类型的本地链接"))
    }
}

/// 这个文件是不是当作文本 / Markdown 打开。
pub(crate) fn is_markdown(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
        Some("md" | "markdown" | "mdx" | "mkd" | "txt" | "text")
    )
}

#[cfg(test)]
mod tests {
    use super::{check_link, is_markdown, Link};
    use std::path::Path;

    #[test]
    fn web_links_are_allowed() {
        assert_eq!(check_link("https://example.com/a?b=1#c"), Ok(Link::Web));
        assert_eq!(check_link(" HTTP://example.com "), Ok(Link::Web));
        assert_eq!(check_link("mailto:a@b.c"), Ok(Link::Web));
    }

    #[test]
    fn dangerous_schemes_are_refused() {
        for url in ["javascript:alert(1)", "file:///C:/Windows/notepad.exe", "ms-settings:display", "data:text/html,x"] {
            let err = check_link(url).unwrap_err();
            assert!(err.contains("安全") || err.contains("锚点"), "{url} -> {err}");
        }
        assert!(check_link(r"\\server\share\x.md").unwrap_err().contains("网络路径"));
        assert!(check_link("//server/share/x.md").unwrap_err().contains("网络路径"));
        assert!(check_link("#heading").unwrap_err().contains("锚点"));
        assert!(check_link("   ").unwrap_err().contains("空"));
    }

    #[test]
    fn local_files_need_a_safe_extension() {
        assert_eq!(check_link("notes.md"), Ok(Link::File("notes.md".to_owned())));
        assert_eq!(check_link(r"sub\pic.PNG"), Ok(Link::File(r"sub\pic.PNG".to_owned())));
        assert_eq!(check_link(r"C:\docs\a.pdf"), Ok(Link::File(r"C:\docs\a.pdf".to_owned())));
        assert_eq!(check_link("notes.md#section"), Ok(Link::File("notes.md#section".to_owned())));
        // 可执行文件、脚本、没有扩展名的文件一律不打开
        for url in [r"C:\Windows\notepad.exe", "script.ps1", "run.bat", "setup.msi", "README"] {
            assert!(check_link(url).is_err(), "{url} must be refused");
        }
    }

    #[test]
    fn markdown_files_are_recognised() {
        assert!(is_markdown(Path::new("a.md")));
        assert!(is_markdown(Path::new("A.MARKDOWN")));
        assert!(is_markdown(Path::new("notes.txt")));
        assert!(!is_markdown(Path::new("a.pdf")));
        assert!(!is_markdown(Path::new("a")));
    }
}