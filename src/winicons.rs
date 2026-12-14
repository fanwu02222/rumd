//! Windows 任务栏 / Alt+Tab 图标。
//!
//! egui 的 [`egui::ViewportBuilder::with_icon`] 只设置了"窗口图标"（WM_SETICON），
//! 窗口"类"上的图标是空的；任务栏和 Alt+Tab 在部分场景会退回类图标，所以看起来就是一块白板。
//! 用 build.cmd 构建的发布版 exe 里有图标资源（tools/embed-icon 嵌入的），但直接 cargo build
//! 出来的没有，所以这里不依赖文件资源：启动后由后台线程解出内嵌的 rumd.ico，等主窗口出现，把类图标补上；
//! 顺带注册应用身份（AppUserModelID），让任务栏把 rumd 当成一个独立应用。
//! 注意：eframe 启动早期会有别的可见顶层窗口，所以这里只认"带标题"的主窗口，
//! 并且写完立刻读回验证。

use std::sync::Mutex;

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
    fn GetWindowTextLengthW(hwnd: isize) -> i32;
    fn GetClassNameW(hwnd: isize, buf: *mut u16, max: i32) -> i32;
    fn SetClassLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
    fn GetClassLongPtrW(hwnd: isize, index: i32) -> isize;
    fn SetLastError(code: u32);
    fn GetLastError() -> u32;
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

/// 枚举到的候选主窗口：本进程、可见、无属主、带标题。
static FOUND: Mutex<Vec<isize>> = Mutex::new(Vec::new());

extern "system" fn enum_cb(hwnd: isize, _lparam: isize) -> i32 {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == std::process::id()
            && IsWindowVisible(hwnd) == 1
            && GetWindow(hwnd, GW_OWNER) == 0
            && GetWindowTextLengthW(hwnd) > 0
        {
            if let Ok(mut v) = FOUND.lock() {
                v.push(hwnd);
            }
        }
    }
    1
}

/// 返回窗口的类名（日志用）。
fn class_name(hwnd: isize) -> String {
    let mut buf = [0u16; 64];
    // SAFETY：buf 是本函数提供的可写缓冲，长度 64
    unsafe {
        GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// 给所有候选主窗口补类图标；全部读回非零才算成功。
fn fix_once(big: isize, small: isize) -> bool {
    if let Ok(mut v) = FOUND.lock() {
        v.clear();
    }
    // SAFETY：回调符合 EnumWindows 的签名，lparam 没用到
    unsafe {
        EnumWindows(Some(enum_cb), 0);
    }
    let list: Vec<isize> = FOUND.lock().map(|v| v.clone()).unwrap_or_default();
    if list.is_empty() {
        return false;
    }
    let mut ok = true;
    for &hwnd in &list {
        // SAFETY：hwnd 是本进程刚枚举到的有效窗口，常量取自 WinUser.h
        unsafe {
            let had_b = GetClassLongPtrW(hwnd, GCLP_HICON);
            let had_s = GetClassLongPtrW(hwnd, GCLP_HICONSM);
            if had_b != 0 && had_s != 0 {
                continue; // 早已设置好
            }
            SetLastError(0);
            let rb = SetClassLongPtrW(hwnd, GCLP_HICON, big);
            let e1 = GetLastError();
            let rs = SetClassLongPtrW(hwnd, GCLP_HICONSM, small);
            let back_b = GetClassLongPtrW(hwnd, GCLP_HICON);
            let back_s = GetClassLongPtrW(hwnd, GCLP_HICONSM);
            log::info!(
                "winicons: hwnd=0x{hwnd:08x} class={:?} 写入 big={rb:#x}(err={e1}) small={rs:#x} 读回 big={back_b:#x} small={back_s:#x}",
                class_name(hwnd)
            );
            if back_b == 0 || back_s == 0 {
                ok = false;
            }
        }
    }
    ok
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
    log::info!(
        "winicons: rumd.ico 共 {} 张图，选 big={}px small={}px",
        count, big.0, small.0
    );
    let hbig = make(big, true)?;
    let hsmall = make(small, false)?;
    Some((hbig, hsmall))
}

/// 启动后台线程：等主窗口出现（最多约 5 秒），把类图标补上。
pub fn fix_when_window_ready() {
    std::thread::spawn(|| {
        let Some((big, small)) = icons_from_ico(include_bytes!("../assets/rumd.ico")) else {
            log::warn!("winicons: 解析 rumd.ico 失败，类图标保持默认");
            return;
        };
        for i in 0..25 {
            if fix_once(big, small) {
                log::info!("winicons: 任务栏/Alt+Tab 类图标就绪（第 {} 次尝试）", i + 1);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        log::warn!("winicons: 5 秒内没有可设置的主窗口，放弃设置类图标");
    });
}
