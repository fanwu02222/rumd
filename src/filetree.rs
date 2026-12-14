//! 文件树的数据部分：列目录、新建、改名、移到回收站。界面在 [`crate::app`]。
//!
//! 列目录和移到回收站可能很慢（大目录、网络盘），调用方把它们放到后台线程里做；
//! 这里都是不碰界面的普通函数。

use std::{collections::BTreeSet, fs, io, path::{Path, PathBuf}};

/// 不进文件树的目录：依赖和缓存。名字以点开头的文件夹本来就不显示，这里只列不 hidden 但没意义的。
const IGNORED: &[&str] = &["node_modules", "__pycache__"];

/// Windows 不允许出现在文件名里的字符。
const BAD_CHARS: &[char] = &['/', '\\', '<', '>', ':', '"', '|', '?', '*'];

/// Windows 留给设备的名字，不能当文件名（带扩展名也不行：`CON.txt` 同样不行）。
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3",
    "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 点一下就能在编辑器里打开的文件。和“打开文件”对话框的过滤条件一致。
pub fn opens_in_editor(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref(),
        Some("md" | "markdown" | "txt")
    )
}

/// 路径最后一段的名字；根目录这种没有名字的就把整个路径显示出来。
pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn normalize(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/');
    #[cfg(windows)]
    {
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.to_owned()
    }
}

/// 是不是同一个路径。Windows 上不分大小写，分隔符写法也可能不一样（`C:/a` 和 `C:\a`）。
pub fn same_path(a: &Path, b: &Path) -> bool {
    a == b || normalize(a) == normalize(b)
}

/// `path` 是不是 `dir` 本身或者在它里面。
pub fn is_within(path: &Path, dir: &Path) -> bool {
    same_path(path, dir) || path.starts_with(dir) || normalize(path).starts_with(&format!("{}/", normalize(dir)))
}

/// 树里的一个节点：一个文件或文件夹。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub path: PathBuf,
    pub name: String,
    pub dir: bool,
    /// 文件夹的直接子项；还没从磁盘读过是 None。文件永远是 None。
    pub children: Option<Vec<Node>>,
}

impl Node {
    pub fn new(path: PathBuf, dir: bool) -> Self {
        let name = file_name(&path);
        Self { path, name, dir, children: None }
    }
}

/// Windows 上带“隐藏”属性的文件也不显示（系统目录里的 Desktop.ini 之类）。
fn is_hidden(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x2 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// 列出 `dir` 的直接子项：文件夹在前，各自按名字排（不分大小写）。
/// 以点开头的文件夹、带隐藏属性的、[`IGNORED`] 里的不列。某一项读不到就跳过，不让一项坏文件拖垮整个目录。
pub fn list_dir(dir: &Path) -> io::Result<Vec<Node>> {
    let mut nodes = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let (Ok(meta), Ok(kind)) = (entry.metadata(), entry.file_type()) else { continue };
        let is_dir = kind.is_dir();
        if (is_dir && name.starts_with('.')) || IGNORED.contains(&name.as_ref()) || is_hidden(&meta) {
            continue;
        }
        nodes.push(Node::new(entry.path(), is_dir));
    }
    nodes.sort_by(|a, b| {
        b.dir.cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(nodes)
}

/// 检查用户输入的文件名：去掉首尾空白；不能是空的，不能带路径或 Windows 不允许的字符。返回能用的名字。
pub fn clean_name(input: &str) -> Result<String, String> {
    let name = input.trim();
    if name.is_empty() {
        return Err(String::from("名字不能是空的"));
    }
    if name == "." || name == ".." {
        return Err(String::from("这个名字不能用"));
    }
    if let Some(bad) = name.chars().find(|c| BAD_CHARS.contains(c) || c.is_control()) {
        return Err(format!("名字里不能有“{bad}”"));
    }
    if name.ends_with('.') {
        return Err(String::from("Windows 不允许名字以点结尾"));
    }
    let stem = name.split('.').next().unwrap_or_default().to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return Err(format!("“{name}”是 Windows 留给设备的名字，不能用"));
    }
    Ok(name.to_owned())
}

/// 新建文件用的名字：末尾没有“点 + 1~5 个字母数字”就补上 `.md`。
fn with_md(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((_, ext)) if (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) => name.to_owned(),
        _ => format!("{name}.md"),
    }
}

/// 在 `dir` 里新建一个空文件，返回它的路径。没写扩展名的名字补上 `.md`。
pub fn create_file(dir: &Path, input: &str) -> Result<PathBuf, String> {
    let name = with_md(&clean_name(input)?);
    let path = dir.join(&name);
    if path.exists() {
        return Err(format!("已经有一个叫“{name}”的了"));
    }
    fs::File::options()
        .write(true)
        .create_new(true)
        .open(&path)
        .map(|_| path)
        .map_err(|e| format!("新建文件失败：{e}"))
}

/// 在 `dir` 里新建一个文件夹，返回它的路径。
pub fn create_dir(dir: &Path, input: &str) -> Result<PathBuf, String> {
    let name = clean_name(input)?;
    let path = dir.join(&name);
    if path.exists() {
        return Err(format!("已经有一个叫“{name}”的了"));
    }
    fs::create_dir(&path).map(|_| path).map_err(|e| format!("新建文件夹失败：{e}"))
}

/// 把 `path` 改名（还在原来的目录里），返回新路径。名字没变时原样返回。
pub fn rename(path: &Path, input: &str) -> Result<PathBuf, String> {
    let name = clean_name(input)?;
    let to = path.parent().map_or_else(|| PathBuf::from(&name), |p| p.join(&name));
    if same_path(&to, path) {
        return Ok(path.to_path_buf());
    }
    if to.exists() {
        return Err(format!("已经有一个叫“{name}”的了"));
    }
    fs::rename(path, &to).map(|_| to).map_err(|e| format!("改名失败：{e}"))
}

/// 移到回收站（还能还原）。可能比较慢，调用方放后台线程。
pub fn trash(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| format!("移到回收站失败：{e}"))
}

/// 文件树的界面状态：根目录、读到的内容、哪些文件夹展开着、哪些正在后台读。
#[derive(Debug, Default)]
pub struct FileTree {
    /// 根目录，总当成展开的。还没确定根目录时是 None。
    pub root: Option<Node>,
    /// 展开着的文件夹
    pub expanded: BTreeSet<PathBuf>,
    /// 正在后台列的目录
    pub loading: BTreeSet<PathBuf>,
    /// 最近一次列目录失败的 (目录, 原因)，显示在树顶上
    pub error: Option<(PathBuf, String)>,
}

impl FileTree {
    /// 换根目录。变了就清空重来，返回是否变了。
    pub fn set_root(&mut self, root: Option<PathBuf>) -> bool {
        let same = match (&self.root, &root) {
            (Some(node), Some(path)) => same_path(&node.path, path),
            (None, None) => true,
            _ => false,
        };
        if same {
            return false;
        }
        self.expanded.clear();
        self.loading.clear();
        self.error = None;
        self.root = root.map(|path| Node::new(path, true));
        true
    }

    /// 按路径找节点；根目录本身也能找到。
    pub fn node(&self, path: &Path) -> Option<&Node> {
        let mut stack: Vec<&Node> = self.root.iter().collect();
        while let Some(node) = stack.pop() {
            if node.path == path {
                return Some(node);
            }
            if let Some(children) = &node.children {
                stack.extend(children);
            }
        }
        None
    }

    fn node_mut(&mut self, path: &Path) -> Option<&mut Node> {
        let mut stack: Vec<&mut Node> = self.root.iter_mut().collect();
        while let Some(node) = stack.pop() {
            if node.path == path {
                return Some(node);
            }
            if let Some(children) = node.children.as_mut() {
                stack.extend(children.iter_mut());
            }
        }
        None
    }

    /// `path` 是不是展开着的。根目录总是展开的。
    pub fn is_expanded(&self, path: &Path) -> bool {
        self.root.as_ref().is_some_and(|r| same_path(&r.path, path)) || self.expanded.contains(path)
    }

    /// 把后台列出来的结果放进树里。`dir` 已经不在树里了（根目录换了、文件夹被删了）就丢掉，返回 false。
    pub fn apply_listed(&mut self, dir: &Path, listed: Result<Vec<Node>, String>) -> bool {
        if self.node(dir).is_none() {
            return false;
        }
        match listed {
            Ok(children) => {
                // 这次没列出来的子项，展开状态也不用留着了
                let stale: Vec<PathBuf> = self
                    .expanded
                    .iter()
                    .filter(|p| p.parent() == Some(dir) && !children.iter().any(|c| &c.path == *p))
                    .cloned()
                    .collect();
                for path in stale {
                    self.expanded.remove(&path);
                }
                if self.error.as_ref().is_some_and(|(d, _)| d == dir) {
                    self.error = None;
                }
                self.node_mut(dir).unwrap().children = Some(children);
            }
            Err(e) => {
                let node = self.node_mut(dir).unwrap();
                // 失败了也当成“读过了”，免得每帧都去重读；错误显示在树顶上
                node.children.get_or_insert_with(Vec::new);
                self.error = Some((dir.to_path_buf(), e));
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一个这次测试独占的临时目录。
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rumd-tree-test-{}-{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        fs::write(path, "").unwrap();
    }

    #[test]
    fn lists_folders_first_then_names_ignoring_case() {
        let dir = temp("list");
        touch(&dir.join("b.md"));
        touch(&dir.join("A.md"));
        touch(&dir.join("a.txt"));
        touch(&dir.join(".gitignore"));
        for d in ["assets", "docs", ".git", "node_modules"] {
            fs::create_dir(dir.join(d)).unwrap();
        }
        let listed: Vec<(String, bool)> = list_dir(&dir).unwrap().into_iter().map(|n| (n.name, n.dir)).collect();
        let expected: Vec<(String, bool)> =
            [("assets", true), ("docs", true), (".gitignore", false), ("A.md", false), ("a.txt", false), ("b.md", false)]
                .into_iter()
                .map(|(n, d)| (n.to_owned(), d))
                .collect();
        assert_eq!(listed, expected);
        assert!(list_dir(&dir).unwrap().iter().all(|n| n.children.is_none()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_names_windows_wont_accept() {
        assert_eq!(clean_name("  notes 2.md "), Ok(String::from("notes 2.md")));
        for bad in ["", "   ", ".", "..", "a/b", "a\\b", "x.", "CON", "con.txt", "LPT1", "a:b", "a\nb"] {
            assert!(clean_name(bad).is_err(), "{bad:?} 不该通过");
        }
    }

    #[test]
    fn creates_renames_and_refuses_to_overwrite() {
        let dir = temp("ops");
        let file = create_file(&dir, "readme").unwrap();
        assert_eq!(file, dir.join("readme.md"));
        assert!(create_file(&dir, "readme").is_err(), "重名要拒绝");
        assert_eq!(create_file(&dir, "v1.2").unwrap(), dir.join("v1.2"));
        assert!(create_dir(&dir, "drafts").unwrap().is_dir());
        assert!(create_dir(&dir, "drafts").is_err());

        let moved = rename(&file, "简介.md").unwrap();
        assert_eq!(moved, dir.join("简介.md"));
        assert!(!file.exists() && moved.exists());
        assert_eq!(rename(&moved, "简介.md").unwrap(), moved, "名字没变就原样返回");
        assert!(rename(&moved, "v1.2").is_err(), "目标已存在要拒绝");
        assert!(rename(&moved, "bad:name").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_tracks_root_and_listed_folders() {
        let w = Path::new("/w");
        let mut tree = FileTree::default();
        assert!(!tree.set_root(None));
        assert!(tree.set_root(Some(w.to_path_buf())));
        assert!(!tree.set_root(Some(w.to_path_buf())), "同一个根目录不用重来");
        assert!(tree.is_expanded(w));
        assert!(!tree.apply_listed(Path::new("/elsewhere"), Ok(Vec::new())));

        let sub = PathBuf::from("/w/docs");
        assert!(tree.apply_listed(w, Ok(vec![Node::new(sub.clone(), true), Node::new(PathBuf::from("/w/a.md"), false)])));
        assert_eq!(tree.root.as_ref().unwrap().children.as_ref().unwrap().len(), 2);
        assert!(!tree.is_expanded(&sub));
        tree.expanded.insert(sub.clone());
        assert!(tree.apply_listed(&sub, Ok(vec![Node::new(PathBuf::from("/w/docs/x.md"), false)])));
        assert!(tree.node(Path::new("/w/docs/x.md")).is_some());

        // 读失败：记下原因，而且算“读过了”
        assert!(tree.apply_listed(&sub, Err(String::from("拒绝访问"))));
        assert_eq!(tree.error.as_ref().map(|(_, e)| e.as_str()), Some("拒绝访问"));
        assert!(tree.node(&sub).unwrap().children.is_some());

        // 根目录换了：展开状态清空，旧目录的回包丢掉
        assert!(tree.set_root(Some(PathBuf::from("/other"))));
        assert!(tree.expanded.is_empty() && tree.error.is_none());
        assert!(!tree.apply_listed(w, Ok(Vec::new())));

        // 子项没了：它的展开状态也清掉
        let gone = PathBuf::from("/other/gone");
        tree.apply_listed(Path::new("/other"), Ok(vec![Node::new(gone.clone(), true)]));
        tree.expanded.insert(gone);
        tree.apply_listed(Path::new("/other"), Ok(Vec::new()));
        assert!(tree.expanded.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn paths_compare_ignoring_case_and_slashes() {
        assert!(same_path(Path::new("C:/Docs"), Path::new("c:\\docs\\")));
        assert!(is_within(Path::new("C:/Docs/a/b.md"), Path::new("c:\\docs")));
        assert!(!is_within(Path::new("C:/Docs2/a.md"), Path::new("C:\\Docs")));
        assert_eq!(file_name(Path::new("C:\\Docs\\a.md")), "a.md");
    }

    #[test]
    fn only_text_files_open_in_the_editor() {
        assert!(opens_in_editor(Path::new("a.MD")));
        assert!(opens_in_editor(Path::new("a.markdown")));
        assert!(!opens_in_editor(Path::new("a.png")));
        assert!(!opens_in_editor(Path::new("a.md.png")));
    }
}
