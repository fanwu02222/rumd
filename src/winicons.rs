//! Windows 任务栏 / Alt+Tab 图标。
//!
//! egui 的 [`egui::ViewportBuilder::with_icon`] 只设置了窗口图标（WM_SETICON），
//! 窗口"类"上的图标是空的；任务栏和 Alt+Tab 在部分场景会退回类图标，而这个 exe
//! 又没有内嵌资源（机器上没有 rc.exe / windres），所以看起来就是一块白板。
//! 这里在启动后把内嵌的 rumd.ico 解出来，自己补到窗口类上；顺带注册应用身份
//! （AppUserModelID），让任务栏把 rumd 当成一个独立应用。

use std::sync::atomic::{AtomicIsize, Ordering};

/// 应用身份（AppUserModelID）：任务栏分组、固定按钮都用它识别应用。
pub fn set_app_id() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetCurrentProcessExplicitAppUserModelID(app_id: *const u16) -> i32;
    }
    let id: Vec<u16> = "deepexi.rumd".encode_utf16().chain([0]).collect();
    // SAFETY：id 是以 NUL 结尾的 UTF-16 字符串，函数只读它，对整个进程生效
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(id.as_ptr());
    }
}

const GW_OWNER: u32 = 4;
const GCLP_HICON: i32 = -14;
const GCLP_HICONSM: i32 = -34;
const LR_DEFAULTSIZE: u32 = 0x0040;

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(cb: Option<extern "system" fn(isize, isize) -> i32>, lparam: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn GetWindow(hwnd: isize, cmd: u32) -> isize;
    fn SetClassLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
    fn CreateIconFromResourceEx(
        presbits: *const u8,
        size: u32,
        ficon: i32,
        version: u32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> isize;
}

static FOUND: AtomicIsize = AtomicIsize::new(0);

extern "system" fn enum_cb(hwnd: isize, _lparam: isize) -> i32 {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        // 本进程的、可见的、没有属主的顶层窗口 = 主窗口
        if pid == std::process::id() && IsWindowVisible(hwnd) == 1 && GetWindow(hwnd, GW_OWNER) == 0 {
            FOUND.store(hwnd, Ordering::Relaxed);
            return 0; // 找到了，停止枚举
        }
    }
    1
}

/// 把图标设到窗口类上（类图标是任务栏 / Alt+Tab 的兜底来源）。成功返回 true。
fn fix_once(big: isize, small: isize) -> bool {
    FOUND.store(0, Ordering::Relaxed);
    // SAFETY：回调符合 EnumWindows 的签名，lparam 没用到
    unsafe {
        EnumWindows(Some(enum_cb), 0);
    }
    let hwnd = FOUND.load(Ordering::Relaxed);
    if hwnd == 0 {
        return false;
    }
    // SAFETY：hwnd 是刚枚举到的本进程有效窗口，两个常量取自 WinUser.h
    unsafe {
        SetClassLongPtrW(hwnd, GCLP_HICON, big);
        SetClassLongPtrW(hwnd, GCLP_HICONSM, small);
    }
    true
}

/// 从 .ico 文件字节里挑出两张图（大图 48、小图 16），做成 HICON（裸句柄值）。
fn icons_from_ico(bytes: &[u8]) -> Option<(isize, isize)> {
    // 结构：6 字节 ICONDIR（保留 2 + 类型 2 + 数量 2），随后每张图 16 字节 ICONDIRENTRY
    if bytes.len() < 6 || u16::from_le_bytes([bytes[2], bytes[3]]) != 1 {
        return None;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    let mut entries: Vec<(u16, u32, u32)> = Vec::new(); // (宽, 数据大小, 数据偏移)
    for i in 0..count {
        let base = 6 + 16 * i;
        if base + 16 > bytes.len() {
            return None;
        }
        let w = u16::from(bytes[base].max(bytes[base + 1])).max(16); // 0 表示 256
        let size = u32::from_le_bytes(bytes[base + 8..base + 12].try_into().ok()?);
        let off = u32::from_le_bytes(bytes[base + 12..base + 16].try_into().ok()?);
        if off as usize + size as usize > bytes.len() {
            return None;
        }
        entries.push((w, size, off));
    }
    let make = |entry: (u16, u32, u32), default_size: bool| -> Option<isize> {
        let (_, size, off) = entry;
        let payload = &bytes[off as usize..off as usize + size as usize];
        // SAFETY：payload 指向有效的图标位图数据；函数会把数据复制进新建的图标
        let hicon = unsafe {
            CreateIconFromResourceEx(
                payload.as_ptr(),
                size,
                1, // fIcon：图标（不是光标）
                0x0003_0000,
                0,
                0,
                if default_size { LR_DEFAULTSIZE } else { 0 },
            )
        };
        (hicon != 0).then_some(hicon)
    };
    // 大图标：最接近 48 的那张（LR_DEFAULTSIZE 会取系统默认尺寸再缩放）
    let big = entries.iter().min_by_key(|(w, _, _)| w.abs_diff(48)).copied()?;
    // 小图标：最接近 16 的那张，按 16x16 建
    let small = entries.iter().min_by_key(|(w, _, _)| w.abs_diff(16)).copied()?;
    let hbig = make(big, true)?;
    let hsmall = make(small, false)?;
    Some((hbig, hsmall))
}

/// 启动后台线程：等主窗口出现（最多约 10 秒），把类图标补上。
pub fn fix_when_window_ready() {
    std::thread::spawn(|| {
        let Some((big, small)) = icons_from_ico(include_bytes!("../assets/rumd.ico")) else {
            return;
        };
        for _ in 0..100 {
            if fix_once(big, small) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });
}
