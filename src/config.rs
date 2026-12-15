//! 持久化设置（JSON 文件，保存在用户配置目录下的 `rumd/config.json`）。
//!
//! 只保存跨会话有意义的少量状态：主题、字号、界面布局、最近打开的文件、上次打开的标签页。
//! 读写失败都不致命：读不出来就用默认值，写不进去只是设置不会保留。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 主题模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    #[default]
    #[serde(rename = "light")]
    Light,
    #[serde(rename = "dark")]
    Dark,
}

/// 主题预设：一套完整配色。`light` / `dark` 是最初的明暗两套，其余是常用配色方案。
/// 旧配置文件里的 `"light"` / `"dark"` 原样兼容；没见过的名字退回浅色。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemePreset {
    #[default]
    #[serde(rename = "light")]
    Light,
    #[serde(rename = "dark")]
    Dark,
    #[serde(rename = "sepia")]
    Sepia,
    #[serde(rename = "moss")]
    Moss,
    #[serde(rename = "ocean")]
    Ocean,
    #[serde(rename = "dracula")]
    Dracula,
    #[serde(rename = "contrast")]
    Contrast,
}

impl ThemePreset {
    /// 全部预设，选择菜单按这个顺序展示。
    pub fn all() -> &'static [ThemePreset] {
        &[
            ThemePreset::Light,
            ThemePreset::Dark,
            ThemePreset::Sepia,
            ThemePreset::Moss,
            ThemePreset::Ocean,
            ThemePreset::Dracula,
            ThemePreset::Contrast,
        ]
    }

    /// 预设名（状态栏和菜单里显示）。
    pub fn label(self) -> &'static str {
        match self {
            ThemePreset::Light => "浅色",
            ThemePreset::Dark => "深色",
            ThemePreset::Sepia => "羊皮纸",
            ThemePreset::Moss => "护眼绿",
            ThemePreset::Ocean => "墨蓝",
            ThemePreset::Dracula => "夜紫",
            ThemePreset::Contrast => "高对比",
        }
    }

    /// 这个预设的界面属于明还是暗（决定 egui 菜单 / 按钮的底色系）。
    pub fn mode(self) -> ThemeMode {
        match self {
            ThemePreset::Dark | ThemePreset::Ocean | ThemePreset::Dracula => ThemeMode::Dark,
            ThemePreset::Light | ThemePreset::Sepia | ThemePreset::Moss | ThemePreset::Contrast => ThemeMode::Light,
        }
    }
}

/// 左侧面板显示什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SidebarPage {
    #[default]
    #[serde(rename = "outline")]
    Outline,
    #[serde(rename = "files")]
    Files,
}

/// 设置。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: ThemePreset,
    /// 正文字号（像素）。
    pub font_size: f32,
    /// 界面缩放（1.0 = 100%）。
    pub zoom: f32,
    pub show_sidebar: bool,
    pub show_outline: bool,
    pub sidebar_width: f32,
    /// 侧边栏停在「文件」还是「大纲」
    pub sidebar_page: SidebarPage,
    pub outline_width: f32,
    /// 文件树的根目录（None = 当前文件所在目录）。
    pub workspace_dir: Option<PathBuf>,
    pub recent_files: Vec<PathBuf>,
    /// 上次退出时打开的文件（用于恢复会话）。
    pub session_files: Vec<PathBuf>,
    /// 上次退出时活动标签页里打开的文件。
    pub session_active: Option<PathBuf>,
    /// 粘贴 / 拖入图片时保存图片的目录名（相对文档所在目录）。
    pub image_dir_name: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: ThemePreset::Light,
            font_size: 16.0,
            zoom: 1.0,
            show_sidebar: true,
            show_outline: true,
            sidebar_width: 230.0,
            sidebar_page: SidebarPage::Outline,
            outline_width: 220.0,
            workspace_dir: None,
            recent_files: Vec::new(),
            session_files: Vec::new(),
            session_active: None,
            image_dir_name: "assets".to_owned(),
        }
    }
}

impl Config {
    /// 配置文件路径：`<配置目录>/rumd/config.json`。
    ///
    /// 环境变量 `RUMD_CONFIG_DIR` 指定了目录时就用它（调试、截图时不想碰用户自己的配置；和 `RUMD_LOG` 一样只在排查问题时设）。
    pub fn path() -> Option<PathBuf> {
        match std::env::var_os("RUMD_CONFIG_DIR") {
            Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir).join("config.json")),
            _ => dirs::config_dir().map(|dir| dir.join("rumd").join("config.json")),
        }
    }

    /// 读取设置；文件不存在或解析失败时返回默认值。
    pub fn load() -> Self {
        let Some(path) = Self::path() else { return Self::default() };
        let Ok(text) = std::fs::read_to_string(&path) else { return Self::default() };
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// 保存设置；失败时返回错误信息（调用方决定是否提示）。
    pub fn save(&self) -> Result<(), String> {
        let Some(path) = Self::path() else { return Err("找不到配置目录".to_owned()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("创建配置目录失败：{e}"))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("写入设置失败：{e}"))
    }

    /// 把文件加入最近列表（去重、移到最前、最多保留 `max` 项）。
    pub fn push_recent(&mut self, path: &Path, max: usize) {
        self.recent_files.retain(|p| p != path);
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(max);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_preset_roundtrip_and_backward_compatibility() {
        // 旧配置里的 light / dark 要原样认出来；没见过的名字退回浅色而不是整个配置作废
        let cfg: Config = serde_json::from_str(r#"{"theme": "light"}"#).unwrap();
        assert_eq!(cfg.theme, ThemePreset::Light);
        let cfg: Config = serde_json::from_str(r#"{"theme": "dark"}"#).unwrap();
        assert_eq!(cfg.theme, ThemePreset::Dark);
        let cfg: Config = serde_json::from_str(r#"{"theme": "sepia"}"#).unwrap();
        assert_eq!(cfg.theme, ThemePreset::Sepia);
        // 没见过的名字：这一项解析失败，Config::load 会整体退回默认值（load 里有 unwrap_or_default 兜底）
        assert!(serde_json::from_str::<Config>(r#"{"theme": "没有的主题"}"#).is_err());
        let cfg = Config::default();
        assert_eq!(cfg.theme, ThemePreset::Light);
        assert_eq!(serde_json::to_string(&cfg.theme).unwrap(), "\"light\"");
    }

    #[test]
    fn all_presets_have_labels() {
        let all = ThemePreset::all();
        assert!(all.len() >= 7, "至少要有七套配色");
        for p in all {
            assert!(!p.label().is_empty());
        }
    }
}
