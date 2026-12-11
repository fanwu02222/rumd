//! 图片：后台线程解码、主线程上传成纹理，按来源缓存；以及粘贴 / 拖入图片时的导入。
//!
//! 只读态的图片段落显示真正的图片；聚焦态显示源码。相对路径按文档所在目录解析，
//! 文件被外部修改后（修改时间变了）会自动重新加载。网络图片不联网下载，只显示占位。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};

/// 加载后最长边的上限（像素），避免超大图片占太多显存。
const MAX_SIDE: u32 = 2048;
/// 一次最多同时解码的图片数。
const MAX_LOADING: usize = 4;

/// 缓存里的一张图片。
#[derive(Clone)]
pub enum ImageState {
    /// 正在解码
    Loading,
    /// 可以显示：纹理和原始像素尺寸
    Ready(TextureHandle, [usize; 2]),
    /// 显示不了，附带原因
    Failed(String),
}

/// 图片地址的解析结果。
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// 本地文件（绝对路径）
    Local(PathBuf),
    /// `http://` / `https://`
    Remote(String),
    Invalid(String),
}

/// 把 Markdown 里的图片地址解析成来源。相对路径按文档所在目录算，会解码 `%20` 这类转义。
pub fn resolve(src: &str, base_dir: Option<&Path>) -> Source {
    let src = src.trim();
    if src.is_empty() {
        return Source::Invalid("图片地址为空".to_owned());
    }
    if src.starts_with("http://") || src.starts_with("https://") {
        return Source::Remote(src.to_owned());
    }
    if src.starts_with("data:") {
        return Source::Invalid("不支持 data: 地址的图片".to_owned());
    }
    let decoded = percent_decode(src);
    let path = Path::new(&decoded);
    if path.is_absolute() {
        Source::Local(path.to_path_buf())
    } else {
        Source::Local(base_dir.map_or_else(|| path.to_path_buf(), |dir| dir.join(path)))
    }
}

/// 解码 URL 里的 `%XX`。不是合法转义就原样保留。
fn percent_decode(s: &str) -> String {
    if !s.contains('%') {
        return s.to_owned();
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() + 0 {
            let hex = &s[i + 1..i + 3];
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Loaded {
    key: String,
    result: Result<(ColorImage, [usize; 2]), String>,
}

/// 图片缓存。每帧调用一次 [`ImageStore::poll`] 把解码好的图片传成纹理。
pub struct ImageStore {
    states: HashMap<String, ImageState>,
    /// 每个来源对应的文件修改时间；和磁盘上不一致时重新加载
    mtimes: HashMap<String, Option<SystemTime>>,
    loading: HashSet<String>,
    tx: Sender<Loaded>,
    rx: Arc<Mutex<Receiver<Loaded>>>,
}

impl Default for ImageStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageStore {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            states: HashMap::new(),
            mtimes: HashMap::new(),
            loading: HashSet::new(),
            tx,
            rx: Arc::new(Mutex::new(rx)),
        }
    }

    /// 取一张图片的当前状态；第一次遇到时会开始后台加载。
    pub fn get(&mut self, src: &str, base_dir: Option<&Path>) -> ImageState {
        let source = resolve(src, base_dir);
        let (key, mtime) = match &source {
            Source::Local(path) => {
                let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
                (format!("file:{}", path.display()), mtime)
            }
            Source::Remote(url) => (format!("url:{url}"), None),
            Source::Invalid(reason) => return ImageState::Failed(reason.clone()),
        };
        match &source {
            Source::Local(path) if mtime.is_none() => {
                let _ = path;
                return ImageState::Failed("找不到图片文件".to_owned());
            }
            Source::Remote(_) => {
                return ImageState::Failed("不联网下载网络图片".to_owned());
            }
            _ => {}
        }
        // 新图片，或者磁盘上的文件变了：重新加载
        if self.mtimes.get(&key) != Some(&mtime) {
            self.states.remove(&key);
            self.loading.remove(&key);
            self.mtimes.insert(key.clone(), mtime);
        }
        if !self.states.contains_key(&key) && self.loading.len() < MAX_LOADING && self.loading.insert(key.clone()) {
            let Source::Local(path) = &source else { unreachable!() };
            let (path, tx, key) = (path.clone(), self.tx.clone(), key.clone());
            std::thread::spawn(move || {
                let result = load_file(&path);
                let _ = tx.send(Loaded { key: key.clone(), result });
            });
        }
        self.states.get(&key).cloned().unwrap_or(ImageState::Loading)
    }

    /// 把解码好的图片传成纹理。加载期间每帧都要调用。
    pub fn poll(&mut self, ctx: &Context) {
        let mut uploaded = 0;
        while let Ok(loaded) = self.rx.lock().map_err(|_| ()).and_then(|rx| rx.try_recv().map_err(|_| ())) {
            self.loading.remove(&loaded.key);
            let state = match loaded.result {
                Ok((image, size)) => {
                    let name = format!("rumd-image-{}", loaded.key);
                    ImageState::Ready(ctx.load_texture(name, image, TextureOptions::LINEAR), size)
                }
                Err(e) => ImageState::Failed(e),
            };
            self.states.insert(loaded.key, state);
            uploaded += 1;
        }
        if uploaded > 0 || !self.loading.is_empty() {
            ctx.request_repaint();
        }
    }

    /// 文档关闭后释放它用到的图片。
    pub fn clear(&mut self) {
        self.states.clear();
        self.mtimes.clear();
    }
}

/// 读文件并解码成纹理数据。太长的边缩到 [`MAX_SIDE`]。
fn load_file(path: &Path) -> Result<(ColorImage, [usize; 2]), String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| format!("打不开图片：{e}"))?
        .decode()
        .map_err(|e| format!("解码失败：{e}"))?;
    let (w, h) = (img.width(), img.height());
    let longest = w.max(h);
    let img = if longest > MAX_SIDE {
        let scale = MAX_SIDE as f32 / longest as f32;
        img.resize_exact(((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1), image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok((ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()), size))
}

/// 文档的图片文件夹。文档还没保存过（没有目录）时返回 None。
fn image_dir(doc_dir: Option<&Path>, dir_name: &str) -> Option<PathBuf> {
    let dir_name = if dir_name.trim().is_empty() { "assets" } else { dir_name.trim() };
    doc_dir.map(|dir| dir.join(dir_name))
}

/// 在 `dir` 里给 `stem.ext` 找一个不重名的文件名。
fn unique_name(dir: &Path, stem: &str, ext: &str) -> String {
    let mut name = format!("{stem}.{ext}");
    let mut n = 2;
    while dir.join(&name).exists() {
        name = format!("{stem}-{n}.{ext}");
        n += 1;
    }
    name
}

/// 把一个图片文件复制进文档的图片文件夹，返回可以直接写进 Markdown 的相对路径（正斜杠）。
pub fn import_file(src: &Path, doc_dir: Option<&Path>, dir_name: &str) -> Result<String, String> {
    let dir = image_dir(doc_dir, dir_name).ok_or_else(|| "文档还没有保存，请先保存再插入图片".to_owned())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建图片文件夹失败：{e}"))?;
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "image".to_owned());
    let ext = src
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp"))
        .unwrap_or_else(|| "png".to_owned());
    let name = unique_name(&dir, &stem, &ext);
    std::fs::copy(src, dir.join(&name)).map_err(|e| format!("复制图片失败：{e}"))?;
    Ok(format!("{}/{}", dir.file_name().map(|s| s.to_string_lossy()).unwrap_or_default(), name))
}

/// 把剪贴板里的图片存成 PNG，返回相对路径（正斜杠）。`stamp` 用在文件名里。
pub fn import_clipboard(img: &ColorImage, doc_dir: Option<&Path>, dir_name: &str, stamp: &str) -> Result<String, String> {
    let dir = image_dir(doc_dir, dir_name).ok_or_else(|| "文档还没有保存，请先保存再粘贴图片".to_owned())?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建图片文件夹失败：{e}"))?;
    let [w, h] = [img.width(), img.height()];
    let pixels: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
    let name = unique_name(&dir, &format!("image-{stamp}"), "png");
    let path = dir.join(&name);
    image::RgbaImage::from_raw(w as u32, h as u32, pixels)
        .ok_or_else(|| "图片数据为空".to_owned())?
        .save(&path)
        .map_err(|e| format!("保存图片失败：{e}"))?;
    Ok(format!("{}/{}", dir.file_name().map(|s| s.to_string_lossy()).unwrap_or_default(), name))
}

/// 判断一个文件是不是图片。
pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .is_some_and(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_sources() {
        assert_eq!(resolve("https://a.b/c.png", None), Source::Remote("https://a.b/c.png".into()));
        assert_eq!(resolve("data:image/png;base64,xx", None), Source::Invalid("不支持 data: 地址的图片".into()));
        assert_eq!(resolve("", None), Source::Invalid("图片地址为空".into()));
        let base = Path::new("/docs");
        assert_eq!(resolve("a%20b.png", Some(base)), Source::Local(PathBuf::from("/docs/a b.png")));
        assert_eq!(resolve(" x.png ", None), Source::Local(PathBuf::from("x.png")));
    }

    #[test]
    fn percent_decode_keeps_bad_escapes() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%E4%B8%AD.png"), "中.png");
    }
}