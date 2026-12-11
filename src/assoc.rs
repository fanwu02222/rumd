//! 把 rumd 登记为 .md 文件的候选打开方式（Windows，写当前用户注册表，无需管理员权限）。
//!
//! Windows 不允许程序直接替用户改某个扩展名的"默认应用"（UserChoice 有哈希保护），
//! 所以这里只做登记：`HKCU\Software\Classes\rumd.md` 建 ProgID（含图标和打开命令），
//! 再在 `.md` 的 `OpenWithProgids` 下加一个 rumd.md 的登记值（不动其它程序已有的关联）。
//! 真正的"设为默认"由用户在资源管理器里确认一次：
//! 右键 .md → 打开方式 → 选择其他应用 → rumd（可勾选"始终"）。

use std::path::Path;

pub const PROGID: &str = "rumd.md";

/// ProgID 的打开命令：`"<exe>" "%1"`。
pub fn open_command(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

#[cfg(windows)]
mod windows_impl {
    use super::{open_command, PROGID};
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    /// 当前程序是否已按当前路径登记过。
    pub fn is_registered() -> bool {
        let Ok(exe) = std::env::current_exe() else { return false };
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let Ok(key) = hkcu.open_subkey("Software\\Classes\\rumd.md\\shell\\open\\command") else {
            return false;
        };
        key.get_value::<String, _>("")
            .map(|cmd| cmd == open_command(&exe))
            .unwrap_or(false)
    }

    /// 登记（幂等，重复执行只是覆盖）。Err 是给用户看的信息。
    pub fn register() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| format!("找不到程序自身路径：{e}"))?;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (prog, _) = hkcu
            .create_subkey("Software\\Classes\\rumd.md")
            .map_err(|e| format!("创建注册表键失败：{e}"))?;
        prog.set_value("", &"rumd Markdown 文档")
            .map_err(|e| format!("写入文件类型描述失败：{e}"))?;
        // 图标：优先用 exe 旁边的 rumd.ico；等以后 exe 里内嵌了资源再改成 exe 本身
        let ico = exe.with_file_name("rumd.ico");
        let icon = if ico.exists() {
            format!("\"{}\"", ico.display())
        } else {
            format!("\"{}\",0", exe.display())
        };
        prog.set_value("DefaultIcon", &icon)
            .map_err(|e| format!("写入图标失败：{e}"))?;
        let (cmd, _) = prog
            .create_subkey("shell\\open\\command")
            .map_err(|e| format!("创建打开命令键失败：{e}"))?;
        cmd.set_value("", &open_command(&exe))
            .map_err(|e| format!("写入打开命令失败：{e}"))?;
        // 在 .md 的 OpenWithProgids 下登记：只加一个空值，其它程序（Typora 等）的关联不受影响
        let (md, _) = hkcu
            .create_subkey("Software\\Classes\\.md\\OpenWithProgids")
            .map_err(|e| format!("打开 .md 的登记键失败：{e}"))?;
        md.set_value(PROGID, &"").map_err(|e| format!("登记到 .md 失败：{e}"))?;
        Ok(())
    }
}

#[cfg(windows)]
pub use windows_impl::{is_registered, register};

#[cfg(not(windows))]
pub fn register() -> Result<(), String> {
    Err("此功能目前只支持 Windows".to_owned())
}

#[cfg(not(windows))]
pub fn is_registered() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_command_quotes_the_exe() {
        assert_eq!(
            open_command(Path::new("C:\\tools\\rumd.exe")),
            "\"C:\\tools\\rumd.exe\" \"%1\""
        );
    }
}
