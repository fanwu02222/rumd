//! 文件日志和 panic 记录。图形界面程序没有控制台，出问题时只能靠日志文件排查。
//!
//! 日志在 `%LOCALAPPDATA%\rumd\rumd.log`，超过 1 MB 就先改名成 `.old` 再重新开始。

use std::fmt;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;

/// 日志文件的位置。
pub fn log_path() -> PathBuf {
    config_dir().join("rumd.log")
}

/// 当前时间，格式 YYYYMMDD-HHMMSS，给粘贴的图片起文件名用。
pub fn timestamp() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs();
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", secs / 3600 % 24, secs / 60 % 60, secs % 60)
}

/// 配置和数据所在的目录：%LOCALAPPDATA%\rumd。
pub fn config_dir() -> PathBuf {
    std::env::var_os("LocalAppData")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("rumd")
}

/// 打开日志文件，安装成全局 logger，并让 panic 也写进日志。只能调用一次。
pub fn init() {
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = log_path();
    // 太大了就轮换一次，免得无限增长
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1024 * 1024) {
        let _ = std::fs::rename(&path, dir.join("rumd.log.old"));
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
    let writer = match file {
        Ok(file) => Mutex::new(Some(file)),
        Err(e) => {
            eprintln!("rumd: 无法打开日志文件 {}：{e}", path.display());
            Mutex::new(None)
        }
    };
    let _ = log::set_boxed_logger(Box::new(FileLogger { writer }));
    // 默认只记 Info；排查问题时设置环境变量 RUMD_LOG=debug 再启动
    log::set_max_level(match std::env::var("RUMD_LOG").as_deref() {
        Ok("debug") => log::LevelFilter::Debug,
        Ok("warn") => log::LevelFilter::Warn,
        Ok("error") => log::LevelFilter::Error,
        Ok("off") => log::LevelFilter::Off,
        _ => log::LevelFilter::Info,
    });
    std::panic::set_hook(Box::new(|info| {
        let location = info.location().map_or(String::from("未知位置"), |l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let payload = info.payload_as_str().unwrap_or("<不是字符串>");
        log::error!("PANIC {location}: {payload}");
        eprintln!("rumd panic at {location}: {payload}");
    }));
    log::info!("---- rumd {} 启动（{}）----", env!("CARGO_PKG_VERSION"), if cfg!(debug_assertions) { "debug" } else { "release" });
}

struct FileLogger {
    writer: Mutex<Option<std::fs::File>>,
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // 图形栈自己的调试输出太多，不写进日志
        const NOISY: &[&str] = &["wgpu", "naga", "egui_wgpu", "egui_glow", "winit", "glutin", "arboard", "calloop"];
        if NOISY.iter().any(|t| record.target().starts_with(t)) {
            return;
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let secs = now.as_secs();
        // 1970-01-01 起的天数 -> 年月日（民用历算公式，够用到 9999 年）
        let days = secs / 86_400;
        let (y, m, d) = civil_from_days(days as i64);
        let line = format!(
            "[{:04}-{:02}-{:02} {:02}:{:02}:{:02}] {} {}\n",
            y,
            m,
            d,
            secs / 3600 % 24,
            secs / 60 % 60,
            secs % 60,
            record.level(),
            record.args()
        );
        if let Ok(mut guard) = self.writer.lock() {
            if let Some(file) = guard.as_mut() {
                let _ = file.write_all(line.as_bytes());
            }
        }
    }

    fn flush(&self) {
        if let Ok(mut guard) = self.writer.lock() {
            if let Some(file) = guard.as_mut() {
                let _ = file.flush();
            }
        }
    }
}

impl fmt::Debug for FileLogger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FileLogger")
    }
}

/// 天数 -> (年, 月, 日)。来自 Howard Hinnant 的算法。
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_right() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(20_797), (2026, 12, 10));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(365), (1971, 1, 1));
    }
}