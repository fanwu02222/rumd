//! 左侧面板：顶上在「文件」和「大纲」之间切换。文件树的界面在这里，数据在 [`crate::filetree`]。

use std::path::{Path, PathBuf};

use egui::{vec2, Align, Color32, Layout, Pos2, RichText, Sense, Shape, TextWrapMode, Ui};

use super::dialogs::{Dialog, TreeAction};
use super::{App, Job};
use crate::{
    config::SidebarPage,
    filetree::{self, Node},
};

/// 画一帧文件树时收集到的操作。画的时候不能改自己，所以先记下来，画完再统一做。
#[derive(Default)]
struct TreeInput {
    open: Vec<PathBuf>,
    toggle: Vec<PathBuf>,
    load: Vec<PathBuf>,
    prompt: Option<TreeAction>,
    delete: Option<PathBuf>,
    refresh: bool,
    pick_folder: bool,
}

/// 文件夹前面的那个小三角：合着朝右，展开朝下。自己画，不依赖字体里有没有这个字形。
fn arrow(painter: &egui::Painter, center: Pos2, open: bool, color: Color32) {
    let (long, short) = (4.0, 3.5);
    let points = if open {
        vec![center + vec2(-long, -short), center + vec2(long, -short), center + vec2(0.0, long)]
    } else {
        vec![center + vec2(-short, -long), center + vec2(-short, long), center + vec2(long, 0.0)]
    };
    painter.add(Shape::convex_polygon(points, color, egui::Stroke::NONE));
}

impl App {
    pub(super) fn sidebar(&mut self, ui: &mut Ui) {
        let mut page = self.config.sidebar_page;
        let mut hide = false;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            for (candidate, title) in [(SidebarPage::Files, "文件"), (SidebarPage::Outline, "大纲")] {
                if ui.selectable_label(page == candidate, RichText::new(title).size(13.0)).clicked() {
                    page = candidate;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(4.0);
                hide = ui.small_button("×").on_hover_text("隐藏侧边栏（Ctrl+\\）").clicked();
            });
        });
        ui.separator();
        self.config.sidebar_page = page;
        if hide {
            self.config.show_sidebar = false;
        }
        match page {
            SidebarPage::Files => self.files_ui(ui),
            SidebarPage::Outline => self.outline_ui(ui),
        }
    }

    fn files_ui(&mut self, ui: &mut Ui) {
        // 根目录：打开过文件夹就是它，否则是当前文件所在的目录
        let root = self.config.workspace_dir.clone().filter(|p| p.is_dir()).or_else(|| self.active_dir());
        self.tree.set_root(root);
        let Some(root_path) = self.tree.root.as_ref().map(|r| r.path.clone()) else {
            ui.add_space(4.0);
            ui.label(RichText::new("打开一个文件或文件夹之后，这里列出它旁边的文件。").small().weak());
            return;
        };
        let mut input = TreeInput::default();
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let name = filetree::file_name(&root_path);
            ui.label(RichText::new(name).strong()).on_hover_text(root_path.display().to_string());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(4.0);
                input.refresh = ui.small_button("刷新").on_hover_text("重新读一遍文件列表").clicked();
                input.pick_folder = ui.small_button("打开文件夹…").on_hover_text("换一个文件夹当根目录（Ctrl+Shift+O）").clicked();
            });
        });
        ui.separator();
        if let Some((_, error)) = &self.tree.error {
            ui.label(RichText::new(error.as_str()).small().color(ui.visuals().warn_fg_color))
                .on_hover_text(error.as_str());
        }
        egui::ScrollArea::vertical().id_salt("rumd-files").auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(2.0);
            if let Some(root) = &self.tree.root {
                match &root.children {
                    None => {
                        ui.label(RichText::new("正在读取…").small().weak());
                        input.load.push(root.path.clone());
                    }
                    Some(children) if children.is_empty() => {
                        ui.label(RichText::new("这个文件夹是空的").small().weak());
                    }
                    Some(children) => self.tree_rows(ui, children, 0, &mut input),
                }
            }
            ui.add_space(8.0);
        });
        self.tree_act(root_path, input);
    }

    fn tree_rows(&self, ui: &mut Ui, nodes: &[Node], depth: usize, input: &mut TreeInput) {
        let indent = 2.0 + depth as f32 * 14.0;
        for node in nodes {
            ui.horizontal(|ui| {
                ui.add_space(indent);
                if node.dir {
                    self.folder_row(ui, node, input);
                } else {
                    self.file_row(ui, node, input);
                }
            });
            if node.dir && self.tree.is_expanded(&node.path) {
                ui.horizontal(|ui| {
                    ui.add_space(indent + 14.0);
                    match &node.children {
                        None => {
                            ui.label(RichText::new("正在读取…").small().weak());
                            input.load.push(node.path.clone());
                        }
                        Some(children) if children.is_empty() => {
                            ui.label(RichText::new("（空文件夹）").small().weak());
                        }
                        Some(_) => {}
                    }
                });
                if let Some(children) = node.children.as_ref().filter(|c| !c.is_empty()) {
                    self.tree_rows(ui, children, depth + 1, input);
                }
            }
        }
    }

    fn folder_row(&self, ui: &mut Ui, node: &Node, input: &mut TreeInput) {
        let open = self.tree.is_expanded(&node.path);
        let color = ui.visuals().text_color();
        let (rect, response) = ui.allocate_exact_size(vec2(12.0, 18.0), Sense::click());
        arrow(ui.painter(), rect.center(), open, color);
        if response.clicked() {
            input.toggle.push(node.path.clone());
        }
        let text = egui::Button::new(RichText::new(&node.name).size(13.0)).frame(false).wrap_mode(TextWrapMode::Truncate);
        let response = ui.add(text).on_hover_text(node.path.display().to_string());
        if response.clicked() {
            input.toggle.push(node.path.clone());
        }
        response.context_menu(|ui| folder_menu(ui, &node.path, input));
    }

    fn file_row(&self, ui: &mut Ui, node: &Node, input: &mut TreeInput) {
        // 和文件夹的名字对齐（让出小三角的位置）
        ui.add_space(14.0);
        let opens = filetree::opens_in_editor(&node.path);
        let is_this = |p: Option<&Path>| p.is_some_and(|p| filetree::same_path(p, &node.path));
        let current = self.tabs.iter().any(|t| is_this(t.doc.path.as_deref()));
        let active = self.active_tab().is_some_and(|t| is_this(t.doc.path.as_deref()));
        let mut text = RichText::new(&node.name).size(13.0);
        if !opens {
            text = text.weak();
        } else if active {
            text = text.strong();
        }
        let button = egui::Button::new(text).frame(false).selected(current).wrap_mode(TextWrapMode::Truncate);
        let response = ui.add(button).on_hover_text(node.path.display().to_string());
        if opens && response.clicked() {
            input.open.push(node.path.clone());
        }
        response.context_menu(|ui| file_menu(ui, &node.path, opens, input));
    }

    /// 把这一帧点的东西做掉。
    fn tree_act(&mut self, root: PathBuf, input: TreeInput) {
        let TreeInput { open, toggle, load, prompt, delete, refresh, pick_folder } = input;
        for path in toggle {
            if !self.tree.expanded.remove(&path) {
                self.tree.expanded.insert(path);
            }
        }
        for path in open {
            self.open_paths([path]);
        }
        if let Some(action) = prompt {
            self.tree_prompt_dialog(action);
        }
        if let Some(path) = delete {
            self.ask_trash(path);
        }
        if pick_folder {
            self.pick_folder();
        }
        if refresh {
            // 根目录和展开着的文件夹都重读；读回来之前旧内容照常显示
            let mut dirs = vec![root];
            dirs.extend(self.tree.expanded.iter().cloned());
            for dir in dirs {
                self.tree_load(dir);
            }
        }
        for dir in load {
            self.tree_load(dir);
        }
    }

    /// 后台列出 `dir`；已经在列了就不重复发。
    fn tree_load(&mut self, dir: PathBuf) {
        if !self.tree.loading.insert(dir.clone()) {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let listed = filetree::list_dir(&dir).map_err(|e| e.to_string());
            let _ = tx.send(Job::TreeListed(dir, listed));
        });
    }

    pub(super) fn tree_listed(&mut self, dir: PathBuf, listed: Result<Vec<Node>, String>) {
        self.tree.loading.remove(&dir);
        self.tree.apply_listed(&dir, listed);
    }

    /// 磁盘上有了增减：把所在的目录重读一遍（它在树里才读）。
    fn tree_changed(&mut self, dir: &Path) {
        if self.tree.node(dir).is_some() {
            self.tree_load(dir.to_path_buf());
        }
    }

    fn tree_prompt_dialog(&mut self, action: TreeAction) {
        let (title, value) = match &action {
            TreeAction::NewFile(_) => (String::from("新建文件"), String::from("未命名.md")),
            TreeAction::NewFolder(_) => (String::from("新建文件夹"), String::from("新建文件夹")),
            TreeAction::Rename(path) => (String::from("重命名"), filetree::file_name(path)),
        };
        self.dialog = Some(Dialog::Prompt { title, value, action });
        self.prompt_focus = true;
    }

    /// 用户在“新建 / 重命名”框里点了确定。
    pub(super) fn tree_prompt_done(&mut self, action: TreeAction, input: String) {
        match action {
            TreeAction::NewFile(dir) => match filetree::create_file(&dir, &input) {
                Ok(path) => {
                    self.tree_changed(&dir);
                    self.open_paths([path]);
                }
                Err(e) => self.message("新建文件失败", e),
            },
            TreeAction::NewFolder(dir) => match filetree::create_dir(&dir, &input) {
                Ok(_) => {
                    self.tree_changed(&dir);
                    // 新建的文件夹在它里面：父文件夹得是展开的才看得见
                    self.tree.expanded.insert(dir);
                }
                Err(e) => self.message("新建文件夹失败", e),
            },
            TreeAction::Rename(from) => match filetree::rename(&from, &input) {
                Ok(to) => {
                    if let Some(parent) = to.parent() {
                        self.tree_changed(parent);
                    }
                    if !filetree::same_path(&from, &to) {
                        self.paths_moved(&from, &to);
                    }
                }
                Err(e) => self.message("改名失败", e),
            },
        }
    }

    /// 磁盘上有东西改了名：打开着的标签页、最近列表、工作区、展开状态都跟过去。
    fn paths_moved(&mut self, from: &Path, to: &Path) {
        for tab in &mut self.tabs {
            if tab.doc.path.as_deref().is_some_and(|p| filetree::same_path(p, from)) {
                tab.doc.path = Some(to.to_path_buf());
            }
        }
        for recent in &mut self.config.recent_files {
            if filetree::same_path(recent, from) {
                *recent = to.to_path_buf();
            }
        }
        if self.config.workspace_dir.as_deref().is_some_and(|w| filetree::same_path(w, from)) {
            self.config.workspace_dir = Some(to.to_path_buf());
        }
        let was_expanded = self.tree.expanded.remove(from);
        self.tree.loading.remove(from);
        if was_expanded {
            self.tree.expanded.insert(to.to_path_buf());
        }
    }

    /// 删除之前先看有没有标签页开着这里面的文件。
    fn ask_trash(&mut self, path: PathBuf) {
        let open = self.tabs.iter().filter(|t| t.doc.path.as_deref().is_some_and(|p| filetree::is_within(p, &path))).count();
        if open > 0 {
            let name = filetree::file_name(&path);
            self.message(
                "先关掉再删除",
                format!("有 {open} 个标签页开着“{name}”里面的文件。先把它们关掉，再删。"),
            );
            return;
        }
        self.dialog = Some(Dialog::ConfirmTrash(path));
    }

    pub(super) fn tree_trash(&mut self, path: PathBuf) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Job::TreeTrashed(path.clone(), filetree::trash(&path)));
        });
    }

    pub(super) fn tree_trashed(&mut self, path: PathBuf, result: Result<(), String>) {
        match result {
            Ok(()) => {
                if let Some(parent) = path.parent() {
                    self.tree_changed(parent);
                }
                self.toast(format!("已移到回收站：{}", filetree::file_name(&path)));
            }
            Err(e) => self.message("删除失败", e),
        }
    }

    fn message(&mut self, title: &str, text: String) {
        self.dialog = Some(Dialog::Message { title: title.to_owned(), text });
    }
}

fn folder_menu(ui: &mut Ui, dir: &Path, input: &mut TreeInput) {
    let path = || dir.to_path_buf();
    if ui.button("新建文件").clicked() {
        input.prompt = Some(TreeAction::NewFile(path()));
        ui.close();
    }
    if ui.button("新建文件夹").clicked() {
        input.prompt = Some(TreeAction::NewFolder(path()));
        ui.close();
    }
    ui.separator();
    if ui.button("重命名").clicked() {
        input.prompt = Some(TreeAction::Rename(path()));
        ui.close();
    }
    if ui.button("移到回收站").clicked() {
        input.delete = Some(path());
        ui.close();
    }
}

fn file_menu(ui: &mut Ui, file: &Path, opens: bool, input: &mut TreeInput) {
    if opens && ui.button("打开").clicked() {
        input.open.push(file.to_path_buf());
        ui.close();
    }
    if ui.button("重命名").clicked() {
        input.prompt = Some(TreeAction::Rename(file.to_path_buf()));
        ui.close();
    }
    if ui.button("移到回收站").clicked() {
        input.delete = Some(file.to_path_buf());
        ui.close();
    }
}
