//! rumd：用纯 Rust 写的所见即所得 Markdown 编辑器。
//!
//! 用法：
//!   rumd [文件…]                              打开编辑器
//!   rumd --export-html <输入.md> <输出.html>
//!   rumd --export-pdf  <输入.md> <输出.pdf>
//!
//! 调试用参数：`--screenshot <png>`（截一张图后退出）、`--exit-after <毫秒>`、`--fresh`（不恢复上次的会话）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
#[cfg(windows)]
mod assoc;
mod block;
mod code_highlight;
mod config;
mod document;
mod editor;
mod export;
mod filetree;
mod images;
mod inline;
mod logging;
mod search;
mod table;
mod textutil;
mod theme;
#[cfg(windows)]
mod winicons;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use app::{App, Launch};

const USAGE: &str = "\
rumd — 所见即所得 Markdown 编辑器

用法：
  rumd [文件…]                          打开编辑器（可以带要打开的文件）
  rumd --export-html <输入.md> <输出.html>
  rumd --export-pdf  <输入.md> <输出.pdf>
  rumd --fresh                          不恢复上次的会话
  rumd --help                           显示这段说明
";

fn main() -> eframe::Result<()> {
    logging::init();
    hide_own_console();
    #[cfg(windows)]
    {
        winicons::set_app_id();
        winicons::fix_when_window_ready();
    }
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let plain: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    if plain.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if plain.iter().any(|a| a == "--version" || a == "-V") {
        println!("rumd {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let launch = match parse_args(args) {
        Ok(launch) => launch,
        Err(text) => {
            eprintln!("rumd：{text}");
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    };
    log::info!("启动参数：{launch:?}");
    if let Some((input, output, pdf)) = &launch.export {
        std::process::exit(export_cli(input, output, *pdf));
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("rumd")
        .with_inner_size([1200.0, 800.0])
        .with_min_inner_size([640.0, 400.0])
        .with_drag_and_drop(true);
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, centered: true, ..Default::default() };
    let result = eframe::run_native("rumd", options, Box::new(move |cc| Ok(Box::new(App::new(cc, launch)))));
    if let Err(e) = &result {
        log::error!("无法启动：{e}");
        eprintln!("rumd 无法启动：{e}");
    }
    result
}

fn parse_args(args: Vec<OsString>) -> Result<Launch, String> {
    let mut launch = Launch::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy().into_owned();
        match text.as_str() {
            "--fresh" => launch.fresh = true,
            "--screenshot" => launch.screenshot = Some(next_path(&mut iter, "--screenshot")?),
            "--exit-after" => {
                let value = next_text(&mut iter, "--exit-after")?;
                let ms = value
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| format!("--exit-after 后面要跟毫秒数，而不是“{value}”"))?;
                launch.exit_after = Some(ms);
            }
            "--export-html" | "--export-pdf" => {
                let pdf = text.ends_with("-pdf");
                let input = next_path(&mut iter, &text)?;
                let output = next_path(&mut iter, &text)?;
                launch.export = Some((input, output, pdf));
            }
            other if other.starts_with("--") => return Err(format!("不认识的参数：{other}")),
            _ => launch.files.push(PathBuf::from(arg)),
        }
    }
    Ok(launch)
}

fn next_text(iter: &mut std::vec::IntoIter<OsString>, flag: &str) -> Result<String, String> {
    iter.next().map(|a| a.to_string_lossy().into_owned()).ok_or_else(|| format!("{flag} 后面要跟一个值"))
}

fn next_path(iter: &mut std::vec::IntoIter<OsString>, flag: &str) -> Result<PathBuf, String> {
    iter.next().map(PathBuf::from).ok_or_else(|| format!("{flag} 后面要跟一个路径"))
}

/// 命令行导出：不开窗口，直接读写文件。返回退出码。
fn export_cli(input: &Path, output: &Path, pdf: bool) -> i32 {
    let started = std::time::Instant::now();
    let result = (|| -> Result<(), String> {
        let doc = document::Document::open(input).map_err(|e| format!("读不了 {}：{e}", input.display()))?;
        let title = doc.title();
        let title = title.strip_suffix(".md").unwrap_or(title.as_str()).to_owned();
        let opts = export::Options {
            title,
            theme: config::Config::load().theme,
            embed_images: true,
            dir: doc.dir(),
        };
        if pdf {
            export::pdf(&doc.text, &opts, output)?;
        } else {
            std::fs::write(output, export::html(&doc.text, &opts))
                .map_err(|e| format!("写不了 {}：{e}", output.display()))?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            eprintln!("已导出 {}（{} 毫秒）", output.display(), started.elapsed().as_millis());
            0
        }
        Err(e) => {
            eprintln!("导出失败：{e}");
            1
        }
    }
}

/// 窗口和任务栏用的图标：打包进程序的一张 PNG，启动时解码成 egui 要的格式。
fn window_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/icon.png");
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    Some(egui::IconData { rgba: image.into_raw(), width, height })
}

/// 调试版带着控制台。从资源管理器双击启动时，这个控制台只有自己一个进程在用，把它收掉；
/// 从终端里启动时控制台是跟别人共用的，留着（还要看输出呢）。
fn hide_own_console() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
            fn FreeConsole() -> i32;
        }
        let mut processes = [0u32; 4];
        // SAFETY: 传的是有效的缓冲区和长度，两个函数都只操作本进程的控制台
        let attached = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
        if attached == 1 {
            unsafe {
                FreeConsole();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_files_and_flags() {
        let launch = parse_args(args(&["a.md", "b.md", "--fresh", "--exit-after", "1500"])).unwrap();
        assert_eq!(launch.files, vec![PathBuf::from("a.md"), PathBuf::from("b.md")]);
        assert!(launch.fresh);
        assert_eq!(launch.exit_after, Some(1500));
        assert!(launch.screenshot.is_none());
        assert!(launch.export.is_none());
    }

    #[test]
    fn parses_export_commands() {
        let launch = parse_args(args(&["--export-html", "in.md", "out.html"])).unwrap();
        assert_eq!(launch.export, Some((PathBuf::from("in.md"), PathBuf::from("out.html"), false)));
        let launch = parse_args(args(&["--export-pdf", "in.md", "out.pdf"])).unwrap();
        assert_eq!(launch.export.as_ref().map(|e| e.2), Some(true));
        assert!(launch.files.is_empty());
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse_args(args(&["--nope"])).is_err());
        assert!(parse_args(args(&["--exit-after", "soon"])).is_err());
        assert!(parse_args(args(&["--screenshot"])).is_err());
        assert!(parse_args(args(&["--export-pdf", "only-one.md"])).is_err());
    }
}