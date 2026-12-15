//! 应用外壳：标签页、后台任务、快捷键、保存流程。界面各部分在同一个目录的其它文件里，
//! 编辑器本身在 [`crate::editor`]。
//!
//! 文件读写和文件对话框都放在后台线程里，界面不会卡住。保存的规则是：主线程把“当时的内容”
//! 和版本号交给后台，写完后版本号还对得上才算保存成功；期间用户又输入了的话，文档仍是
//! “已修改”，因为磁盘上的内容确实落后于编辑器。

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use egui::{Context, ViewportCommand};

use crate::config::Config;
use crate::document::Document;
use crate::editor::Editor;
use crate::images::ImageStore;
use crate::search::Search;
use crate::theme::{self, EditorPalette, Typography};

mod bars;
mod dialogs;
mod keys;
mod menus;
mod pickers;
mod save;
mod settings;
mod tree;

/// 一个打开的文档。
pub struct Tab {
    /// 标签页的编号，关掉之后也不回收。后台任务是按它找回标签页的（下标会随着关闭变化）。
    pub id: usize,
    pub doc: Document,
    pub editor: Editor,
    /// 用户对某次外部修改选了“保留我的修改”之后，记住那时的文件时间；文件没再变就不再问
    pub outside_seen: Option<SystemTime>,
    /// 编辑器 id 用的盐值，关掉标签页时还给应用回收
    pub salt: &'static str,
}

/// 后台线程做完的事。
pub(crate) enum Job {
    /// 用户在“打开文件”框里选了文件（取消就是空的）
    PickedOpen(Vec<PathBuf>),
    /// 用户在“另存为”框里选了路径：(路径, 标签页)
    PickedSave(Option<PathBuf>, usize),
    /// 用户选了导出位置：(路径, 是否 PDF, 标签页)
    PickedExport(Option<PathBuf>, bool, usize),
    /// 后台保存的结果：(标签页, 发出去时的版本号, 文件, 结果)
    Saved(usize, u64, PathBuf, Result<SystemTime, String>),
    Exported(Result<PathBuf, String>),
    PickedImage(Option<PathBuf>),
    /// 文件树：一个目录列完了（目录, 它的直接子项）
    TreeListed(PathBuf, Result<Vec<crate::filetree::Node>, String>),
    /// 文件树：移到回收站的结果（被删的那一项, 结果）
    TreeTrashed(PathBuf, Result<(), String>),
}

/// “先保存再关闭”要关的是什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Closing {
    /// 关掉这个标签页
    Tab(usize),
    /// 关掉所有标签页然后退出
    Quit,
}

/// 屏幕上短暂显示的提示。
pub(crate) struct Toast {
    pub text: String,
    pub until: Instant,
}

/// 程序启动时命令行给的任务。
#[derive(Clone, Debug, Default)]
pub struct Launch {
    /// 启动时打开的文件
    pub files: Vec<PathBuf>,
    /// 截图保存到哪里（截完就退出）
    pub screenshot: Option<PathBuf>,
    /// 运行这么多毫秒后退出（调试用）
    pub exit_after: Option<u64>,
    /// 不恢复上次的会话（截图、调试时用）
    pub fresh: bool,
    /// 导出命令：输入、输出、是否 PDF。做完就退出，不开窗口
    pub export: Option<(PathBuf, PathBuf, bool)>,
}

pub struct App {
    config: Config,
    tabs: Vec<Tab>,
    active: usize,
    next_tab_id: usize,
    free_salts: Vec<&'static str>,
    palette: EditorPalette,
    typography: Typography,
    images: ImageStore,
    search: Search,
    /// 查找条件改了：要重新找一遍
    search_stale: bool,
    /// 上次查找时对应的 (标签页, 文档版本号)
    searched: Option<(usize, u64)>,
    find_open: bool,
    /// 下次画面查找栏时把键盘焦点放进查找框
    find_focus: bool,
    replace: String,
    /// 这一帧查找框有没有键盘焦点
    find_focused: bool,
    tx: Sender<Job>,
    jobs: Receiver<Job>,
    dialog: Option<dialogs::Dialog>,
    /// 设置对话框停在哪个分类（关了再开还在那一页）
    settings_page: settings::SettingsPage,
    /// 左侧面板里文件树的状态
    tree: crate::filetree::FileTree,
    /// 下次画面时把键盘焦点放进“新建 / 重命名”的输入框
    prompt_focus: bool,
    toast: Option<Toast>,
    /// 保存完之后要做的事
    closing: Option<Closing>,
    /// 等着保存的标签页
    save_queue: Vec<usize>,
    /// 正在后台写盘的标签页
    saving: Vec<usize>,
    /// “保存完又发现改过”重复了几轮
    save_rounds: u8,
    /// 开着的文件对话框个数
    pickers: usize,
    /// 上一次检查磁盘上的文件有没有变
    last_watch: Instant,
    launch: Launch,
    started: Instant,
    frames: u32,
    shot_taken: Arc<AtomicBool>,
    /// 是我们自己要求关窗口的：不用再问“要不要保存”
    quitting: bool,
    /// 粘贴图片时生成的文件名前缀
    stamp: String,
    /// 上一次写进窗口标题的文字，没变就不重复发
    last_title: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, launch: Launch) -> Self {
        let ctx = &cc.egui_ctx;
        let config = Config::load();
        let (fonts, info) = theme::font_definitions();
        ctx.set_fonts(fonts);
        if !info.cjk_found {
            log::warn!("没有找到中文字体，中文会显示成方框");
        }
        let typography = Typography::new(config.font_size);
        let palette = theme::apply(ctx, config.theme, &typography);
        ctx.set_zoom_factor(config.zoom);
        let (tx, jobs) = mpsc::channel();
        let mut app = App {
            config,
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 0,
            free_salts: Vec::new(),
            palette,
            typography,
            images: ImageStore::new(),
            search: Search { pattern: String::new(), case_sensitive: false, hits: Vec::new(), current: None },
            search_stale: true,
            searched: None,
            find_open: false,
            find_focus: false,
            replace: String::new(),
            find_focused: false,
            tx,
            jobs,
            dialog: None,
            settings_page: Default::default(),
            tree: Default::default(),
            prompt_focus: false,
            toast: None,
            closing: None,
            save_queue: Vec::new(),
            saving: Vec::new(),
            save_rounds: 0,
            pickers: 0,
            last_watch: Instant::now(),
            launch,
            started: Instant::now(),
            frames: 0,
            shot_taken: Arc::new(AtomicBool::new(false)),
            quitting: false,
            stamp: crate::logging::timestamp(),
            last_title: String::new(),
        };
        app.open_start_files();
        if app.tabs.is_empty() {
            app.open_doc(Ok(sample_document()));
        }
        app.toast("点正文直接编辑 · Ctrl+/ 切换源码模式 · Ctrl+S 保存 · Ctrl+F 查找");
        log::info!("启动完成，打开 {} 个标签页", app.tabs.len());
        // 调试 / 截图用：RUMD_START_DIALOG=settings 启动时直接打开设置对话框（和 RUMD_LOG 一样只在排查问题时设）
        if std::env::var("RUMD_START_DIALOG").as_deref() == Ok("settings") {
            app.dialog = Some(dialogs::Dialog::Settings);
        }
        // 同样是调试 / 截图用：RUMD_START_SIDEBAR=files 让侧边栏停在文件页
        if std::env::var("RUMD_START_SIDEBAR").as_deref() == Ok("files") {
            app.config.show_sidebar = true;
            app.config.sidebar_page = crate::config::SidebarPage::Files;
        }
        app
    }

    /// 命令行给了文件就只开它们；否则恢复上次的会话。
    fn open_start_files(&mut self) {
        for path in self.launch.files.clone() {
            if path.is_dir() {
                self.open_folder(path);
                continue;
            }
            self.open_doc(Document::open(&path).map_err(|e| format!("{}：{e}", path.display())));
        }
        if !self.launch.files.is_empty() || self.launch.fresh {
            return;
        }
        let restore = self.config.session_active.clone();
        for path in self.config.session_files.clone() {
            if path.is_file() {
                self.open_doc(Document::open(&path).map_err(|e| format!("{}：{e}", path.display())));
            }
        }
        if let Some(path) = restore {
            if let Some(i) = self.tabs.iter().position(|t| t.doc.path.as_deref() == Some(path.as_path())) {
                self.active = i;
            }
        }
    }

    pub(super) fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast { text: text.into(), until: Instant::now() + Duration::from_secs(4) });
    }

    pub(super) fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub(super) fn tab(&self, id: usize) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub(super) fn active_dir(&self) -> Option<PathBuf> {
        self.active_tab().and_then(|t| t.doc.dir())
    }

    /// 打开一个文档。已经在别的标签页里的文件直接切过去。
    pub(super) fn open_doc(&mut self, result: Result<Document, String>) {
        match result {
            Ok(doc) => {
                if let Some(path) = &doc.path {
                    if let Some(i) = self.tabs.iter().position(|t| t.doc.path.as_deref() == Some(path.as_path())) {
                        self.active = i;
                        self.search_stale = true;
                        return;
                    }
                }
                self.next_tab_id += 1;
                let id = self.next_tab_id;
                // 盐值要活到程序结束，所以只在没有可回收的时候才新建一个
                let salt: &'static str = match self.free_salts.pop() {
                    Some(salt) => salt,
                    None => Box::leak(format!("rumd-tab-{id}").into_boxed_str()),
                };
                if let Some(path) = doc.path.clone() {
                    self.config.push_recent(&path, 12);
                }
                self.tabs.push(Tab { id, doc, editor: Editor::new(salt), outside_seen: None, salt });
                self.active = self.tabs.len() - 1;
                self.search_stale = true;
                self.find_focus = false;
            }
            Err(e) => {
                log::error!("打不开文件：{e}");
                self.toast(format!("打不开：{e}"));
            }
        }
    }

    /// 打开一批文件或文件夹。文件夹当成文件树的根目录。
    pub(super) fn open_paths(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for path in paths {
            if path.is_dir() {
                self.open_folder(path);
                continue;
            }
            self.open_doc(Document::open(&path).map_err(|e| format!("{}：{e}", path.display())));
        }
    }

    /// 把一个文件夹当成文件树的根目录：亮出侧边栏，停在文件页。
    pub(super) fn open_folder(&mut self, path: PathBuf) {
        self.config.workspace_dir = Some(path);
        self.config.show_sidebar = true;
        self.config.sidebar_page = crate::config::SidebarPage::Files;
    }

    pub(super) fn new_tab(&mut self) {
        self.open_doc(Ok(Document::new_untitled()));
    }

    /// 关掉标签页。有没保存的修改就先问。
    pub(super) fn close_tab(&mut self, index: usize) {
        let Some(tab) = self.tabs.get(index) else { return };
        if tab.doc.is_dirty() {
            self.active = index;
            self.dialog = Some(dialogs::Dialog::Unsaved(tab.id));
            return;
        }
        self.drop_tab(tab.id);
    }

    /// 不做任何检查，直接关掉标签页。
    pub(super) fn drop_tab(&mut self, id: usize) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else { return };
        let removed = self.tabs.remove(index);
        self.free_salts.push(removed.salt);
        self.save_queue.retain(|t| *t != id);
        self.saving.retain(|t| *t != id);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        self.search_stale = true;
        // 最后一个标签页也关了：图片缓存没人用了，释放掉（它是所有标签页共享的，不能关一个就清）
        if self.tabs.is_empty() {
            self.images.clear();
        }
    }

    /// 退出：有没保存的就先问。
    pub(super) fn request_quit(&mut self, ctx: &Context) {
        if self.dirty_count() > 0 {
            self.dialog = Some(dialogs::Dialog::UnsavedAll);
            return;
        }
        self.quit(ctx);
    }

    pub(super) fn quit(&mut self, ctx: &Context) {
        self.quitting = true;
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    pub(super) fn dirty_tabs(&self) -> Vec<usize> {
        self.tabs.iter().filter(|t| t.doc.is_dirty()).map(|t| t.id).collect()
    }

    pub(super) fn dirty_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.doc.is_dirty()).count()
    }

    // ---- 一帧 ----

    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.frames += 1;
        self.poll_jobs(&ctx);
        self.global_keys(&ctx);

        // 菜单栏、标签栏、状态栏用浅灰底，跟正文的白纸区分开
        let style = ui.style().clone();
        let chrome = egui::Frame::side_top_panel(&style).fill(self.palette.block_bg);
        let menu = egui::Panel::top("rumd-menu").exact_size(26.0).frame(chrome).show(ui, |ui| self.menu_bar(ui));
        let mut menu_edge = Some(menu.response.rect);
        let mut sidebar_edge = None;
        egui::Panel::top("rumd-tabs").exact_size(30.0).frame(chrome).show(ui, |ui| self.tab_bar(ui));
        if self.find_open {
            egui::Panel::top("rumd-find").exact_size(34.0).show(ui, |ui| self.find_bar(ui));
        }
        // 没有标签页时只有文件树还有意义（工作区定下来之后照样能从里面打开文件）
        let files_without_tabs =
            self.config.sidebar_page == crate::config::SidebarPage::Files && self.config.workspace_dir.is_some();
        if self.config.show_sidebar && (!self.tabs.is_empty() || files_without_tabs) {
            let width = self.config.sidebar_width;
            let panel = egui::Panel::left("rumd-sidebar")
                .default_size(width)
                .size_range(150.0..=520.0)
                .resizable(true)
                .show(ui, |ui| self.sidebar(ui));
            // 拖动改宽度之后也记得住
            let rect = panel.response.rect;
            sidebar_edge = Some(rect);
            self.config.sidebar_width = rect.width();
        }
        // 编辑器自己不画背景，底色由这块面板给
        let paper = self.palette.paper;
        let frame = egui::Frame::central_panel(ui.style()).fill(paper);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| self.editor_area(ui));
        egui::Panel::bottom("rumd-status").exact_size(24.0).frame(chrome).show(ui, |ui| self.status_bar(ui));

        // 面板之间的边界线画在所有面板之后，否则会被中央面板的底色盖掉
        let rule = egui::Stroke::new(1.0, self.palette.rule);
        if let Some(rect) = menu_edge.take() {
            ui.painter().hline(rect.x_range(), rect.bottom(), rule);
        }
        if let Some(rect) = sidebar_edge {
            ui.painter().vline(rect.right(), rect.y_range(), rule);
        }

        // 提示画在最上面
        self.draw_dialog(&ctx);
        self.draw_toast(&ctx);
        self.housekeeping(&ctx);
    }

    fn housekeeping(&mut self, ctx: &Context) {
        // 窗口标题：有修改的文档前面加个圆点
        let title = match self.active_tab() {
            Some(t) => format!("{}{} — rumd", if t.doc.is_dirty() { "● " } else { "" }, t.doc.title()),
            None => String::from("rumd"),
        };
        if title != self.last_title {
            self.last_title = title.clone();
            ctx.send_viewport_cmd(ViewportCommand::Title(title));
        }
        // 没有标签页了就退出
        if self.tabs.is_empty() {
            self.quit(ctx);
            return;
        }
        // 每秒看一眼磁盘上的文件有没有被别的程序改过（只看当前标签页）
        if self.last_watch.elapsed() >= Duration::from_secs(1) {
            self.last_watch = Instant::now();
            self.watch_files(ctx);
        }
        self.reclaim_focus(ctx);
        // 调试自动化：截图、到时间退出
        if let Some(path) = self.launch.screenshot.clone() {
            if self.shot_taken.load(Ordering::Acquire) {
                self.quit(ctx);
            } else if self.frames == 12 {
                let taken = self.shot_taken.clone();
                ctx.request_screenshot(move |img| save_png(&img, &path, &taken));
            }
        }
        if let Some(ms) = self.launch.exit_after {
            if self.started.elapsed() >= Duration::from_millis(ms) {
                log::info!("运行 {ms} 毫秒后按 --exit-after 退出");
                self.quit(ctx);
            }
        }
        // 文件变化、提示消失这些不是输入触发的，定时重画一帧
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

fn save_png(img: &egui::ColorImage, path: &std::path::Path, done: &AtomicBool) {
    let [w, h] = img.resolution();
    let buf: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
    let saved = image::RgbaImage::from_raw(w as u32, h as u32, buf)
        .ok_or_else(|| format!("截图数据不对，无法保存（{w}x{h}）"))
        .and_then(|rgba| rgba.save(path).map_err(|e| e.to_string()));
    match saved {
        Ok(()) => log::info!("截图已保存：{}（{w}x{h}）", path.display()),
        Err(e) => log::error!("截图保存失败：{e}"),
    }
    done.store(true, Ordering::Release);
}

/// 行数、字符数、字数。字符数不含空白；一个汉字算一个字，一段连续的字母或数字算一个字。
pub fn counts(text: &str) -> (usize, usize, usize) {
    let mut lines = 1;
    let mut chars = 0;
    let mut words = 0;
    let mut in_word = false;
    for c in text.chars() {
        if c == '\n' {
            lines += 1;
            in_word = false;
        } else if c.is_whitespace() {
            in_word = false;
        } else {
            chars += 1;
            let cjk = matches!(
                c,
                '\u{3040}'..='\u{30FF}'
                    | '\u{3400}'..='\u{4DBF}'
                    | '\u{4E00}'..='\u{9FFF}'
                    | '\u{F900}'..='\u{FAFF}'
                    | '\u{AC00}'..='\u{D7AF}'
            );
            if cjk {
                words += 1;
                in_word = false;
            } else if c.is_alphanumeric() {
                if !in_word {
                    words += 1;
                }
                in_word = true;
            } else {
                in_word = false;
            }
        }
    }
    (lines, chars, words)
}

/// 第一次启动时打开的示例文档。
pub fn sample_document() -> Document {
    Document::from_text(include_str!("../sample.md").to_owned(), None)
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn on_exit(&mut self) {
        // 截图是调试动作：不能把它打开的文件当成用户的会话写进配置
        if self.launch.screenshot.is_some() {
            log::info!("截图模式退出，不保存设置");
            return;
        }
        self.config.session_files = self.tabs.iter().filter_map(|t| t.doc.path.clone()).collect();
        self.config.session_active = self.active_tab().and_then(|t| t.doc.path.clone());
        if let Err(e) = self.config.save() {
            log::error!("设置保存失败：{e}");
        }
        log::info!("退出");
    }
}

#[cfg(test)]
mod tests {
    use super::counts;

    #[test]
    fn counts_like_a_status_bar() {
        assert_eq!(counts(""), (1, 0, 0));
        assert_eq!(counts("hello world"), (1, 10, 2));
        assert_eq!(counts("a\nb\n\nc"), (4, 3, 3));
        // 一个汉字算一个字；标点算字符、不算字
        assert_eq!(counts("你好，世界"), (1, 5, 4));
        // 中英文混排：汉字各算一个，英文按词算
        assert_eq!(counts("用 Rust 写"), (1, 6, 3));
        // 连字符把日期拆成三段数字
        assert_eq!(counts("2026-12-10"), (1, 10, 3));
    }
}