//! 主题：七套配色预设、中文字体、编辑器调色板。
//!
//! Markdown 元素（标题、代码、引用条、链接……）不直接用 egui 的 `Visuals`，而是走这里的
//! [`EditorPalette`]：界面绘制和 [`crate::inline`] 生成 `LayoutJob` 用的是同一份颜色，
//! 所以聚焦块（编辑态）和只读块的观感一致，以后加自定义主题也只改这一处。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::epaint::text::VariationCoords;
use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, FontTweak, TextStyle, Visuals};

use crate::config::{ThemeMode, ThemePreset};

/// 由 0xRRGGBB 构造不透明颜色。
pub const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// 由 0xRRGGBB 和透明度（0..=255，0 = 全透明）构造颜色。
pub fn rgba(hex: u32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied((hex >> 16) as u8, (hex >> 8) as u8, hex as u8, alpha)
}

/// 编辑器调色板（Markdown 元素的颜色）。
#[derive(Clone, Debug, PartialEq)]
pub struct EditorPalette {
    /// 正文底色
    pub paper: Color32,
    /// 正文文字
    pub text: Color32,
    /// 一到六级标题
    pub heading: [Color32; 6],
    /// 行内代码的底色 / 文字
    pub code_bg: Color32,
    pub code_text: Color32,
    /// 代码块、数学块、表格的底色 / 文字 / 边框
    pub block_bg: Color32,
    pub block_text: Color32,
    pub block_border: Color32,
    /// 引用块的竖条 / 文字
    pub quote_bar: Color32,
    pub quote_text: Color32,
    /// 链接
    pub link: Color32,
    /// 分隔线、表格线
    pub rule: Color32,
    /// 列表项目符号 / 有序编号
    pub bullet: Color32,
    /// 任务列表：未勾选 / 已勾选（文字变灰加删除线）
    pub task_todo: Color32,
    pub task_done: Color32,
    /// 编辑态显示的结构标记（`#`、`-`、`>`）
    pub marker: Color32,
    /// 源码模式：标记 / 关键字 / 字符串 / 数字 / 注释
    pub src_marker: Color32,
    pub src_keyword: Color32,
    pub src_string: Color32,
    pub src_number: Color32,
    pub src_comment: Color32,
    /// 选区
    pub selection: Color32,
    /// 光标
    pub cursor: Color32,
    /// 源码模式的行号
    pub line_number: Color32,
    /// 搜索命中 / 当前命中
    pub search_hit: Color32,
    pub search_current: Color32,
    /// 聚焦块的淡色底 / 只读块悬停时的淡色底
    pub focus_bg: Color32,
    pub hover_bg: Color32,
    /// 图片占位框
    pub image_border: Color32,
    /// 表头底色
    pub table_head_bg: Color32,
    /// front matter（YAML 头）文字
    pub front_matter: Color32,
    /// 错误 / 警告（比如图片找不到）
    pub warning: Color32,
}

impl EditorPalette {
    pub fn light() -> Self {
        Self {
            paper: rgb(0xffffff),
            text: rgb(0x24292f),
            heading: [
                rgb(0x0b3a66),
                rgb(0x134d8a),
                rgb(0x1b5fa0),
                rgb(0x2670b4),
                rgb(0x3381c6),
                rgb(0x4493d6),
            ],
            code_bg: rgb(0xe9eaec),
            code_text: rgb(0xc7254e),
            block_bg: rgb(0xf6f8fa),
            block_text: rgb(0x1f2328),
            block_border: rgb(0xd0d7de),
            quote_bar: rgb(0xb9c2cc),
            quote_text: rgb(0x57606a),
            link: rgb(0x0969da),
            rule: rgb(0xd0d7de),
            bullet: rgb(0x57606a),
            task_todo: rgb(0x57606a),
            task_done: rgb(0x8c959f),
            marker: rgb(0xa8b0b9),
            src_marker: rgb(0x9a6700),
            src_keyword: rgb(0x8250df),
            src_string: rgb(0x0a3069),
            src_number: rgb(0x0550ae),
            src_comment: rgb(0x6e7781),
            selection: rgb(0xb3d7ff),
            cursor: rgb(0x24292f),
            line_number: rgb(0xb0b8c0),
            search_hit: rgb(0xffe08a),
            search_current: rgb(0xffab40),
            focus_bg: rgba(0x0366d6, 0x0c),
            hover_bg: rgba(0x0366d6, 0x07),
            image_border: rgb(0xd0d7de),
            table_head_bg: rgb(0xf1f3f5),
            front_matter: rgb(0x6e7781),
            warning: rgb(0xb42318),
        }
    }

    pub fn dark() -> Self {
        Self {
            paper: rgb(0x1e2127),
            text: rgb(0xd4d8de),
            heading: [
                rgb(0x79b8ff),
                rgb(0x8fc3ff),
                rgb(0xa2cdff),
                rgb(0xb3d6ff),
                rgb(0xc3dfff),
                rgb(0xd2e7ff),
            ],
            code_bg: rgb(0x3a3f49),
            code_text: rgb(0xff9b9b),
            block_bg: rgb(0x191c21),
            block_text: rgb(0xd8dce2),
            block_border: rgb(0x3a3f49),
            quote_bar: rgb(0x5a626d),
            quote_text: rgb(0xa9b1bc),
            link: rgb(0x58a6ff),
            rule: rgb(0x3a3f49),
            bullet: rgb(0xa9b1bc),
            task_todo: rgb(0xa9b1bc),
            task_done: rgb(0x767e88),
            marker: rgb(0x5f6772),
            src_marker: rgb(0xe3b341),
            src_keyword: rgb(0xd2a8ff),
            src_string: rgb(0xa5d6ff),
            src_number: rgb(0x79c0ff),
            src_comment: rgb(0x8b949e),
            selection: rgb(0x2f4f7a),
            cursor: rgb(0xd4d8de),
            line_number: rgb(0x4f5762),
            search_hit: rgb(0x7a5a00),
            search_current: rgb(0xa86400),
            focus_bg: rgba(0x58a6ff, 0x14),
            hover_bg: rgba(0x58a6ff, 0x0c),
            image_border: rgb(0x3a3f49),
            table_head_bg: rgb(0x272b33),
            front_matter: rgb(0x8b949e),
            warning: rgb(0xff8a80),
        }
    }

    /// 羊皮纸：米黄底、深棕字，像在旧纸上写字。
    pub fn sepia() -> Self {
        Self {
            paper: rgb(0xf8f2e3),
            text: rgb(0x433a2d),
            heading: [
                rgb(0x7a4f2d),
                rgb(0x8a6139),
                rgb(0x9a7245),
                rgb(0xa88353),
                rgb(0xb69463),
                rgb(0xc2a575),
            ],
            code_bg: rgb(0xefe6cf),
            code_text: rgb(0xa03b2e),
            block_bg: rgb(0xf3ebd8),
            block_text: rgb(0x4a4033),
            block_border: rgb(0xdccfae),
            quote_bar: rgb(0xc9b98f),
            quote_text: rgb(0x7d7057),
            link: rgb(0xa56b3b),
            rule: rgb(0xdccfae),
            bullet: rgb(0x7d7057),
            task_todo: rgb(0x7d7057),
            task_done: rgb(0xa39877),
            marker: rgb(0xb3a582),
            src_marker: rgb(0x9a6700),
            src_keyword: rgb(0x8f5f9e),
            src_string: rgb(0x9d5c2f),
            src_number: rgb(0x8f6c1f),
            src_comment: rgb(0x8a7d63),
            selection: rgb(0xe6d3a3),
            cursor: rgb(0x433a2d),
            line_number: rgb(0xc4b48d),
            search_hit: rgb(0xf5d67a),
            search_current: rgb(0xe89c3f),
            focus_bg: rgba(0xa56b3b, 0x0d),
            hover_bg: rgba(0xa56b3b, 0x08),
            image_border: rgb(0xdccfae),
            table_head_bg: rgb(0xefe6cf),
            front_matter: rgb(0x8a7d63),
            warning: rgb(0xa8321f),
        }
    }

    /// 护眼绿：豆沙绿底，长时间看眼睛舒服。
    pub fn moss() -> Self {
        Self {
            paper: rgb(0xcce8cf),
            text: rgb(0x2b3a2e),
            heading: [
                rgb(0x1d5c3f),
                rgb(0x2a6e4d),
                rgb(0x387f5b),
                rgb(0x469069),
                rgb(0x54a177),
                rgb(0x62b285),
            ],
            code_bg: rgb(0xbddbc1),
            code_text: rgb(0x9e3a4a),
            block_bg: rgb(0xbfe0c3),
            block_text: rgb(0x2f4234),
            block_border: rgb(0x9cc4a2),
            quote_bar: rgb(0x8fb894),
            quote_text: rgb(0x566d59),
            link: rgb(0x216e4e),
            rule: rgb(0x9cc4a2),
            bullet: rgb(0x566d59),
            task_todo: rgb(0x566d59),
            task_done: rgb(0x8aa38d),
            marker: rgb(0xa3bda7),
            src_marker: rgb(0x8f6c1f),
            src_keyword: rgb(0x6a4db8),
            src_string: rgb(0x27506b),
            src_number: rgb(0x2a6b3f),
            src_comment: rgb(0x6d8a70),
            selection: rgb(0x9fd3a6),
            cursor: rgb(0x2b3a2e),
            line_number: rgb(0x9dbaa1),
            search_hit: rgb(0xe3cf7c),
            search_current: rgb(0xd98f3f),
            focus_bg: rgba(0x1f6f43, 0x10),
            hover_bg: rgba(0x1f6f43, 0x0a),
            image_border: rgb(0x9cc4a2),
            table_head_bg: rgb(0xbddbc1),
            front_matter: rgb(0x6d8a70),
            warning: rgb(0xa8321f),
        }
    }

    /// 墨蓝：One Dark 风格的深蓝灰。
    pub fn ocean() -> Self {
        Self {
            paper: rgb(0x252b35),
            text: rgb(0xccd4de),
            heading: [
                rgb(0x61afef),
                rgb(0x74bdf3),
                rgb(0x87cbf7),
                rgb(0x9ad9fb),
                rgb(0xade7ff),
                rgb(0xc0f5ff),
            ],
            code_bg: rgb(0x303945),
            code_text: rgb(0xe06c75),
            block_bg: rgb(0x1c232c),
            block_text: rgb(0xc8d0da),
            block_border: rgb(0x343e4b),
            quote_bar: rgb(0x4c5a6b),
            quote_text: rgb(0x9aa7b5),
            link: rgb(0x61afef),
            rule: rgb(0x343e4b),
            bullet: rgb(0x9aa7b5),
            task_todo: rgb(0x9aa7b5),
            task_done: rgb(0x6b7887),
            marker: rgb(0x5a6875),
            src_marker: rgb(0xd19a66),
            src_keyword: rgb(0xc678dd),
            src_string: rgb(0x98c379),
            src_number: rgb(0xd19a66),
            src_comment: rgb(0x7f8c9b),
            selection: rgb(0x3a4b66),
            cursor: rgb(0xccd4de),
            line_number: rgb(0x4a5765),
            search_hit: rgb(0x8a6d1f),
            search_current: rgb(0xb37418),
            focus_bg: rgba(0x61afef, 0x16),
            hover_bg: rgba(0x61afef, 0x0e),
            image_border: rgb(0x343e4b),
            table_head_bg: rgb(0x2b333f),
            front_matter: rgb(0x7f8c9b),
            warning: rgb(0xe06c75),
        }
    }

    /// 夜紫：Dracula 风格的深紫。
    pub fn dracula() -> Self {
        Self {
            paper: rgb(0x282a36),
            text: rgb(0xf8f8f2),
            heading: [
                rgb(0xff79c6),
                rgb(0xc8a3fa),
                rgb(0xd3b3fb),
                rgb(0xdec3fc),
                rgb(0xe9d3fd),
                rgb(0xf4e3fe),
            ],
            code_bg: rgb(0x343746),
            code_text: rgb(0xff79c6),
            block_bg: rgb(0x21222d),
            block_text: rgb(0xe6e6df),
            block_border: rgb(0x44475a),
            quote_bar: rgb(0x6272a4),
            quote_text: rgb(0xa9adc4),
            link: rgb(0x8be9fd),
            rule: rgb(0x44475a),
            bullet: rgb(0xa9adc4),
            task_todo: rgb(0xa9adc4),
            task_done: rgb(0x6f7390),
            marker: rgb(0x565869),
            src_marker: rgb(0xffb86c),
            src_keyword: rgb(0xff79c6),
            src_string: rgb(0xf1fa8c),
            src_number: rgb(0xbd93f9),
            src_comment: rgb(0x6272a4),
            selection: rgb(0x44475a),
            cursor: rgb(0xf8f8f0),
            line_number: rgb(0x565869),
            search_hit: rgb(0x8f5a1f),
            search_current: rgb(0xc66b1f),
            focus_bg: rgba(0xbd93f9, 0x18),
            hover_bg: rgba(0xbd93f9, 0x10),
            image_border: rgb(0x44475a),
            table_head_bg: rgb(0x343746),
            front_matter: rgb(0x6272a4),
            warning: rgb(0xff5555),
        }
    }

    /// 高对比：纯黑白，给看得吃力的用户。
    pub fn contrast() -> Self {
        Self {
            paper: rgb(0xffffff),
            text: rgb(0x000000),
            heading: [
                rgb(0x000000),
                rgb(0x1a1a1a),
                rgb(0x333333),
                rgb(0x4d4d4d),
                rgb(0x666666),
                rgb(0x808080),
            ],
            code_bg: rgb(0xf0f0f0),
            code_text: rgb(0x8b0000),
            block_bg: rgb(0xf5f5f5),
            block_text: rgb(0x000000),
            block_border: rgb(0x767676),
            quote_bar: rgb(0x767676),
            quote_text: rgb(0x1a1a1a),
            link: rgb(0x0000ee),
            rule: rgb(0x767676),
            bullet: rgb(0x1a1a1a),
            task_todo: rgb(0x1a1a1a),
            task_done: rgb(0x767676),
            marker: rgb(0x808080),
            src_marker: rgb(0x8a5a00),
            src_keyword: rgb(0x5500aa),
            src_string: rgb(0x004a99),
            src_number: rgb(0x006600),
            src_comment: rgb(0x5a5a5a),
            selection: rgb(0x8ab8ff),
            cursor: rgb(0x000000),
            line_number: rgb(0x8c8c8c),
            search_hit: rgb(0xffd500),
            search_current: rgb(0xff8c00),
            focus_bg: rgba(0x000000, 0x10),
            hover_bg: rgba(0x000000, 0x08),
            image_border: rgb(0x767676),
            table_head_bg: rgb(0xe8e8e8),
            front_matter: rgb(0x5a5a5a),
            warning: rgb(0xa80000),
        }
    }

    /// 预设对应的调色板。
    pub fn preset(preset: ThemePreset) -> Self {
        match preset {
            ThemePreset::Light => Self::light(),
            ThemePreset::Dark => Self::dark(),
            ThemePreset::Sepia => Self::sepia(),
            ThemePreset::Moss => Self::moss(),
            ThemePreset::Ocean => Self::ocean(),
            ThemePreset::Dracula => Self::dracula(),
            ThemePreset::Contrast => Self::contrast(),
        }
    }
}

impl ThemePreset {
    /// 主题选择菜单里的小色块：用这个主题的正文底色。
    pub fn swatch(self) -> Color32 {
        EditorPalette::preset(self).paper
    }
}

// ---------------------------------------------------------------------------
// 字体与文字样式
// ---------------------------------------------------------------------------

/// 编辑器排版参数：各元素的字号与行高。
#[derive(Clone, Debug, PartialEq)]
pub struct Typography {
    /// 正文字号
    pub body: f32,
    pub code: f32,
    pub heading: [f32; 6],
    /// 行高倍数
    pub line_height: f32,
    /// 粗体字体族（系统里有粗体字形时）
    pub bold: Option<FontFamily>,
}

impl Typography {
    pub fn new(body_size: f32) -> Self {
        Self {
            body: body_size,
            code: (body_size * 0.9).max(10.0),
            heading: [
                body_size * 1.85,
                body_size * 1.5,
                body_size * 1.25,
                body_size * 1.1,
                body_size * 1.0,
                (body_size * 0.9).max(10.0),
            ],
            line_height: 1.65,
            bold: None,
        }
    }

    pub fn body_font(&self) -> FontId {
        FontId::proportional(self.body)
    }

    pub fn code_font(&self) -> FontId {
        FontId::monospace(self.code)
    }

    /// `level` 为 1..=6。
    pub fn heading_font(&self, level: u8) -> FontId {
        let index = (level.clamp(1, 6) - 1) as usize;
        FontId::proportional(self.heading[index])
    }

    /// 正文行高（像素）。
    pub fn body_line_height(&self) -> f32 {
        self.body * self.line_height
    }
}

/// 加到字体定义里的中文字体的名字（`font_data` 的 key）。
pub const CJK_FONT_NAME: &str = "rumd-cjk";
/// 粗体中文字体的名字。
pub const CJK_BOLD_FONT_NAME: &str = "rumd-cjk-bold";
/// 粗体字体族的名字（`FontFamily::Name`）。
pub const BOLD_FAMILY: &str = "rumd-bold";

/// egui 内置的图标字体。它们只含图标，放在各字体列表最前面，保证控件里的图标不被别的字体顶掉。
const ICON_FONTS: &[&str] = &["egui-icons", "NotoEmoji-Regular", "emoji-icon-font"];

/// 字体加载结果里，排版时需要知道的信息。
#[derive(Clone, Debug, PartialEq)]
pub struct FontInfo {
    /// 是否找到了中文字体（没找到时中文会显示成方框）
    pub cjk_found: bool,
    /// 粗体字体族；系统里没有粗体字形时为 None
    pub bold_family: Option<FontFamily>,
}

/// 构造带中文字体的字体定义。
///
/// egui 按列表顺序逐个字体回退，缺字形才轮到下一个，所以顺序很重要：
///
/// * 比例字体：图标 → 中文字体 → egui 内置字体。中文字体排在内置字体前面，拉丁字母也由它
///   渲染，这样中英文风格统一（微软雅黑的西文本来就很好看）。
/// * 等宽字体：图标 → 内置的 Hack → 中文字体。代码里的拉丁字母用等宽字体，中文注释回退到中文字体。
/// * 粗体：和比例字体相同的列表，只是把中文字体换成粗体那一份。
///
/// 找不到系统中文字体时保持 egui 的默认字体（中文会显示成方框）。
pub fn font_definitions() -> (FontDefinitions, FontInfo) {
    let mut fonts = FontDefinitions::default();
    let Some(cjk) = load_cjk_fonts() else {
        return (fonts, FontInfo { cjk_found: false, bold_family: None });
    };
    let mut icons: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .map(|list| list.iter().filter(|f| ICON_FONTS.contains(&f.as_str())).cloned().collect())
        .unwrap_or_default();
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        icons.extend(fonts.families.get(&family).into_iter().flatten().filter(|f| ICON_FONTS.contains(&f.as_str())).cloned());
    }
    fonts.font_data.insert(CJK_FONT_NAME.to_owned(), Arc::new(cjk.regular));
    let proportional = family_list(&icons, &[CJK_FONT_NAME, "Ubuntu-Light"]);
    fonts.families.insert(FontFamily::Monospace, family_list(&icons, &["Hack", CJK_FONT_NAME]));
    let bold_family = cjk.bold.map(|bold| {
        fonts.font_data.insert(CJK_BOLD_FONT_NAME.to_owned(), Arc::new(bold));
        let family = FontFamily::Name(Arc::from(BOLD_FAMILY));
        fonts.families.insert(family.clone(), family_list(&icons, &[CJK_BOLD_FONT_NAME, "Ubuntu-Light"]));
        family
    });
    // 比例字体最后再写：上面读的是它的默认列表
    fonts.families.insert(FontFamily::Proportional, proportional);
    (fonts, FontInfo { cjk_found: true, bold_family })
}

/// 图标字体在前、`order` 在后的字体列表。
fn family_list(icons: &[String], order: &[&str]) -> Vec<String> {
    let mut list = icons.to_vec();
    list.extend(order.iter().map(|name| (*name).to_owned()));
    list
}

/// 找到的中文字体。
struct CjkFonts {
    regular: FontData,
    /// 粗体；系统里没有粗体字形时为 None
    bold: Option<FontData>,
}

/// 按平台常见顺序找一个中文字体。
fn load_cjk_fonts() -> Option<CjkFonts> {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let win = PathBuf::from(&windir).join("Fonts");
    let mac = Path::new("/System/Library/Fonts");
    let noto = Path::new("/usr/share/fonts/opentype/noto");
    let han = Path::new("/usr/share/fonts/opentype/source-han-sans");
    let wqy = Path::new("/usr/share/fonts/truetype/wqy");
    // (目录, 常规体, 粗体)；粗体为空表示没有单独的粗体文件
    let candidates: [(&Path, &str, &str); 11] = [
        (&win, "msyh.ttc", "msyhbd.ttc"),
        (&win, "NotoSansSC-VF.ttf", ""),
        (&win, "simhei.ttf", ""),
        (&win, "simsun.ttc", ""),
        (mac, "PingFang.ttc", ""),
        (mac, "STHeiti Light.ttc", ""),
        (noto, "NotoSansCJK-Regular.ttc", "NotoSansCJK-Bold.ttc"),
        (han, "SourceHanSansSC-Regular.otf", "SourceHanSansSC-Bold.otf"),
        (wqy, "wqy-microhei.ttc", ""),
        (wqy, "wqy-zenhei.ttc", ""),
        (Path::new("/usr/share/fonts/truetype/droid"), "DroidSansFallbackFull.ttf", ""),
    ];
    for (dir, regular, bold) in candidates {
        if let Some(fonts) = load_font_pair(&dir.join(regular), &dir.join(bold)) {
            return Some(fonts);
        }
    }
    // Linux 的字体目录因发行版而异：按文件名在常见目录里找一遍
    let roots = [Path::new("/usr/share/fonts"), Path::new("/usr/local/share/fonts")];
    for (_, regular, bold) in candidates.iter().skip(6).take(4) {
        let Some(regular_path) = find_named(&roots, regular) else { continue };
        let bold_path = if bold.is_empty() { None } else { find_named(&roots, bold) };
        let no_bold = Path::new("");
        if let Some(fonts) = load_font_pair(&regular_path, bold_path.as_deref().unwrap_or(no_bold)) {
            return Some(fonts);
        }
    }
    None
}

/// 读取一对（常规体, 粗体）字体文件。粗体文件不存在时，试试常规体是不是可变字体。
fn load_font_pair(regular: &Path, bold: &Path) -> Option<CjkFonts> {
    let bytes = Arc::new(std::fs::read(regular).ok()?);
    let data = FontData::from_blob(bytes.clone(), 0);
    let bold = match std::fs::read(bold) {
        Ok(b) if !b.is_empty() => Some(FontData::from_owned(b)),
        _ => bold_of_variable(&bytes),
    };
    Some(CjkFonts { regular: data, bold })
}

/// 可变字体（带 `wght` 轴）可以用同一份文件变出粗体，不占额外内存。
fn bold_of_variable(bytes: &Arc<Vec<u8>>) -> Option<FontData> {
    let data = FontData::from_blob(bytes.clone(), 0);
    let variable = data.variation_axes().iter().any(|axis| format!("{:?}", axis.tag).contains("wght"));
    variable.then(|| {
        let tweak = FontTweak { coords: VariationCoords::new([("wght", 700.0)]), ..Default::default() };
        data.tweak(tweak)
    })
}

/// 在 `roots` 里按文件名（不区分大小写）找一个文件。
fn find_named(roots: &[&Path], name: &str) -> Option<PathBuf> {
    for root in roots {
        for entry in walkdir::WalkDir::new(root).max_depth(5).follow_root_links(true) {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() {
                continue;
            }
            if entry.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                return Some(entry.path().to_path_buf());
            }
        }
    }
    None
}
/// 应用主题：界面配色、字体字号。返回编辑器调色板。
pub fn apply(ctx: &egui::Context, preset: ThemePreset, typography: &Typography) -> EditorPalette {
    let palette = EditorPalette::preset(preset);
    let mode = preset.mode();
    ctx.set_visuals_of(egui::Theme::Dark, ui_visuals(ThemeMode::Dark, &palette));
    ctx.set_visuals_of(egui::Theme::Light, ui_visuals(ThemeMode::Light, &palette));
    ctx.set_theme(match mode {
        ThemeMode::Light => egui::ThemePreference::Light,
        ThemeMode::Dark => egui::ThemePreference::Dark,
    });
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(13.5));
        style.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        style.text_styles.insert(TextStyle::Monospace, typography.code_font());
        style.text_styles.insert(TextStyle::Heading, FontId::proportional(17.0));
        style.spacing.item_spacing = egui::vec2(8.0, 4.0);
        style.spacing.button_padding = egui::vec2(6.0, 3.0);
        style.spacing.interact_size = egui::vec2(24.0, 22.0);
        style.interaction.selectable_labels = false;
    });
    palette
}

/// 深色主题里“弱化”文字和纸面至少要有的对比度（WCAG AA 对普通文字的要求是 4.5）。
const WEAK_TEXT_CONTRAST: f32 = 4.6;

/// 相对亮度（WCAG）：sRGB 分量转线性后加权。
fn luminance(c: Color32) -> f32 {
    fn channel(v: u8) -> f32 {
        let v = v as f32 / 255.0;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    }
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

/// 对比度（WCAG）：同色是 1，黑对白是 21。
fn contrast(a: Color32, b: Color32) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// 深色主题的“弱化”文字色：把 `text` 往 `paper` 方向淡，淡到和纸面的对比度刚好是
/// [`WEAK_TEXT_CONTRAST`]，既比正常文字淡，又读得清。`text` 自己都不够这个对比度时原样返回。
fn weak_text_color(text: Color32, paper: Color32) -> Color32 {
    if contrast(text, paper) <= WEAK_TEXT_CONTRAST {
        return text;
    }
    let mut strong = 0.0_f32; // 还够对比度
    let mut faint = 1.0_f32; // 已经不够
    for _ in 0..16 {
        let mid = (strong + faint) / 2.0;
        if contrast(text.lerp_to_gamma(paper, mid), paper) >= WEAK_TEXT_CONTRAST {
            strong = mid;
        } else {
            faint = mid;
        }
    }
    text.lerp_to_gamma(paper, strong)
}

/// 界面（菜单、侧栏、状态栏）用的配色：egui 的默认配色，底色换成编辑器纸张色。
fn ui_visuals(mode: ThemeMode, palette: &EditorPalette) -> Visuals {
    let mut visuals = match mode {
        ThemeMode::Light => Visuals::light(),
        ThemeMode::Dark => Visuals::dark(),
    };
    visuals.panel_fill = palette.paper;
    visuals.window_fill = palette.paper;
    visuals.extreme_bg_color = palette.block_bg;
    visuals.faint_bg_color = palette.block_bg;
    visuals.hyperlink_color = palette.link;
    visuals.selection.bg_fill = palette.selection;
    visuals.text_edit_bg_color = Some(palette.paper);
    // 面板之间、菜单里的分隔线：用正文里水平线的颜色，浅灰，看得见但不抢眼
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, palette.rule);
    // “弱化”文字（非活动标签名、状态栏字数、侧栏里打不开的文件名、各种提示）。
    // egui 的默认做法是给文字色打六成透明度：浅色纸面上是变淡，深色纸面上却变成发暗发糊，小字看不清。
    // 深色模式改成按对比度定色；浅色模式保持 egui 默认，观感不变。
    // 基准取按钮、标签这些正常文字用的颜色，而不是 egui 的非交互文字色 gray(140)——
    // 后者在深色纸面上本身只有 5 左右的对比度，再淡就没有余量了。
    if mode == ThemeMode::Dark {
        let text = visuals.widgets.inactive.fg_stroke.color;
        visuals.weak_text_color = Some(weak_text_color(text, palette.paper));
    }
    visuals
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemePreset;

    #[test]
    fn every_palette_is_complete_and_readable() {
        for p in ThemePreset::all() {
            let pal = EditorPalette::preset(*p);
            assert_ne!(pal.text, pal.paper, "{:?}: 正文和底色不能相同", p);
            assert_ne!(pal.link, pal.paper, "{:?}: 链接要看得见", p);
            assert_ne!(pal.code_text, pal.code_bg, "{:?}: 行内代码文字和底色不能相同", p);
            let mut hs: Vec<u32> = pal.heading.iter().map(|c| u32::from_be_bytes([c.r(), c.g(), c.b(), c.a()])).collect();
            hs.sort();
            hs.dedup();
            assert_eq!(hs.len(), 6, "{:?}: 六级标题颜色各不相同", p);
        }
    }

    #[test]
    fn weak_text_is_legible_on_every_dark_theme() {
        for p in ThemePreset::all().iter().filter(|p| p.mode() == ThemeMode::Dark) {
            let pal = EditorPalette::preset(*p);
            let visuals = ui_visuals(ThemeMode::Dark, &pal);
            let text = visuals.widgets.inactive.fg_stroke.color;
            let weak = visuals.weak_text_color.expect("深色主题应该显式指定弱化文字色");
            let c = contrast(weak, pal.paper);
            assert!(c >= 4.5, "{p:?}: 弱化文字 {weak:?} 在纸面 {paper:?} 上对比度只有 {c:.2}", p = p, paper = pal.paper);
            assert!(contrast(weak, pal.paper) < contrast(text, pal.paper), "{:?}: 弱化文字要比正常文字淡", p);
            assert!(contrast(weak, pal.block_bg) >= 4.0, "{:?}: 弱化文字在面板底色上也要读得清", p);
        }
    }

    #[test]
    fn weak_text_color_keeps_text_that_is_already_faint() {
        let paper = rgb(0x252b35);
        assert_eq!(weak_text_color(paper, paper), paper, "和纸面同色时不该凭空变亮");
        let faint = rgb(0x3a4250);
        assert_eq!(weak_text_color(faint, paper), faint, "本来就不够对比度的颜色原样返回");
        let weak = weak_text_color(rgb(0xd7d7d7), paper);
        assert!((contrast(weak, paper) - 4.5..4.7).contains(&contrast(weak, paper)), "对比度应落在 4.5 到 4.7 之间，实际 {:.3}", contrast(weak, paper));
    }

    #[test]
    fn light_theme_keeps_egui_default_weak_text() {
        for p in ThemePreset::all().iter().filter(|p| p.mode() == ThemeMode::Light) {
            assert!(ui_visuals(ThemeMode::Light, &EditorPalette::preset(*p)).weak_text_color.is_none(), "{:?}: 浅色主题不改 egui 默认的弱化文字", p);
        }
    }

    #[test]
    fn preset_mode_matches_the_name() {
        for p in ThemePreset::all() {
            match p {
                ThemePreset::Dark | ThemePreset::Ocean | ThemePreset::Dracula => {
                    assert_eq!(p.mode(), ThemeMode::Dark, "{:?} 应该是深色系", p)
                }
                _ => assert_eq!(p.mode(), ThemeMode::Light, "{:?} 应该是浅色系", p),
            }
        }
    }
}
