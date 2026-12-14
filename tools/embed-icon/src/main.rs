//! 把图标嵌进 Windows 的 exe / dll，不需要 rc.exe / windres。
//!
//! 原理：Windows 自带的 `BeginUpdateResource` / `UpdateResource` / `EndUpdateResource`
//! 可以直接往已有的 PE 文件里增删资源。本工具解析 .ico 文件，把每张图写成一条
//! `RT_ICON`，再生成一条 `RT_GROUP_ICON` 把它们归成一组（资源管理器、任务栏固定按钮、
//! 文件关联用的都是这一组）。
//!
//! 用法（用在 `cargo build` **之后**——链接器不认识 .res，只能后处理）：
//!   embed-icon <exe> --ico <图标.ico>

use std::env;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[link(name = "kernel32")]
extern "system" {
    fn BeginUpdateResourceW(file_name: *const u16, delete_existing: i32) -> *mut c_void;
    fn UpdateResourceW(
        update: *mut c_void,
        kind: *const u16,
        name: *const u16,
        language: u16,
        data: *const u8,
        size: u32,
    ) -> i32;
    fn EndUpdateResourceW(update: *mut c_void, discard: i32) -> i32;
}

/// 资源类型（MAKEINTRESOURCE：指针值就是整数 ID）。
fn rt(id: usize) -> *const u16 {
    id as *const u16
}
const RT_ICON: usize = 3;
const RT_GROUP_ICON: usize = 14;
/// 语言 ID：0x0409 = 英语（美国）。资源查找会退回任意语言，这里只是给个常规值。
const LANG: u16 = 0x0409;

fn fail(msg: String) -> ExitCode {
    eprintln!("embed-icon：{msg}");
    ExitCode::FAILURE
}

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let (exe, ico) = match parse(&args) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    match run(&exe, &ico) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// 解析命令行：一个位置的 exe 路径 + 必填的 `--ico`。
fn parse(args: &[String]) -> Result<(PathBuf, PathBuf), String> {
    let mut exe: Option<PathBuf> = None;
    let mut ico: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ico" => {
                i += 1;
                ico = Some(PathBuf::from(args.get(i).ok_or("--ico 后面要跟一个值")?));
            }
            "--help" | "-h" => {
                println!("用法：embed-icon <exe> --ico <图标.ico>");
                std::process::exit(0);
            }
            other if other.starts_with("--") => return Err(format!("不认识的参数：{other}")),
            other => {
                if exe.is_some() {
                    return Err(format!("多余的位置参数：{other}"));
                }
                exe = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }
    let exe = exe.ok_or("要指定要处理的 exe 文件")?;
    let ico = ico.ok_or("要用 --ico 指定图标文件")?;
    Ok((exe, ico))
}

fn run(exe: &Path, ico_path: &Path) -> Result<(), String> {
    let ico = std::fs::read(ico_path).map_err(|e| format!("读不了 {}：{e}", ico_path.display()))?;
    let (group, images) = parse_ico(&ico).map_err(|e| format!("{} 不是有效的 .ico：{e}", ico_path.display()))?;

    let path = wide(&exe.to_string_lossy());
    // SAFETY：path 是以 NUL 结尾的 UTF-16 路径；0 = 保留文件里已有的其它资源
    let handle = unsafe { BeginUpdateResourceW(path.as_ptr(), 0) };
    if handle.is_null() {
        return Err(format!(
            "BeginUpdateResource 失败（文件不存在、正在运行中，或不是 PE 文件）：{}",
            last_error()
        ));
    }
    let written = unsafe { write_all(handle, &group, &images) };
    // SAFETY：handle 有效；出错时传 1 丢弃全部改动，文件保持原样
    let committed = unsafe { EndUpdateResourceW(handle, i32::from(written.is_err())) };
    written?;
    if committed == 0 {
        return Err(format!("EndUpdateResource 失败：{}", last_error()));
    }
    let size = std::fs::metadata(exe).map_err(|e| e.to_string())?.len();
    println!(
        "embed-icon：已嵌入 {} 张图标（{}），{} 现在是 {} 字节",
        images.len(),
        ico_path.display(),
        exe.display(),
        size
    );
    Ok(())
}

/// 把图标组写进已打开的更新句柄。任何一条失败都返回 Err（调用方负责丢弃）。
///
/// # Safety
/// `handle` 必须是 `BeginUpdateResourceW` 返回的有效句柄。
unsafe fn write_all(handle: *mut c_void, group: &[u8], images: &[Vec<u8>]) -> Result<(), String> {
    for (id, img) in images.iter().enumerate() {
        let name = (id + 1) as *const u16;
        if UpdateResourceW(handle, rt(RT_ICON), name, LANG, img.as_ptr(), img.len() as u32) == 0 {
            return Err(format!("UpdateResource(RT_ICON #{}) 失败：{}", id + 1, last_error()));
        }
    }
    let group_ptr = 1usize as *const u16;
    if UpdateResourceW(handle, rt(RT_GROUP_ICON), group_ptr, LANG, group.as_ptr(), group.len() as u32) == 0 {
        return Err(format!("UpdateResource(RT_GROUP_ICON) 失败：{}", last_error()));
    }
    Ok(())
}

/// 读一个小端 u16 / u32；越界返回 Err。
fn u16_at(b: &[u8], i: usize) -> Result<u16, String> {
    b.get(i..i + 2)
        .and_then(|s| s.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or_else(|| format!("偏移 {i} 处数据不足"))
}

fn u32_at(b: &[u8], i: usize) -> Result<u32, String> {
    b.get(i..i + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| format!("偏移 {i} 处数据不足"))
}

/// 解析 .ico（ICONDIR + ICONDIRENTRY[]），生成 RT_GROUP_ICON 的数据并切出各张图的字节。
/// 目录项按 14 字节的 GRPICONDIRENTRY 重排：前 12 字节照抄，最后 4 字节的“数据偏移”
/// 换成 2 字节的 RT_ICON ID（第 n 张图的 ID = n + 1）。
fn parse_ico(bytes: &[u8]) -> Result<(Vec<u8>, Vec<Vec<u8>>), String> {
    if bytes.len() < 6 {
        return Err("文件太短".to_owned());
    }
    let kind = u16_at(bytes, 2)?;
    if kind != 1 {
        return Err(format!("不是图标文件（类型字段是 {kind}，应为 1）"));
    }
    let count = u16_at(bytes, 4)? as usize;
    if count == 0 {
        return Err("图标文件里没有任何图".to_owned());
    }
    let mut group = vec![0u8; 6 + 14 * count];
    group[2] = 1; // GRPICONDIR：类型 1
    group[4] = count as u8;
    group[5] = (count >> 8) as u8;
    let mut images = Vec::with_capacity(count);
    for n in 0..count {
        let dir = 6 + 16 * n;
        let (size, offset) = (u32_at(bytes, dir + 8)? as usize, u32_at(bytes, dir + 12)? as usize);
        let data = bytes
            .get(offset..offset + size)
            .ok_or_else(|| format!("第 {} 张图的数据范围超出文件", n + 1))?;
        images.push(data.to_vec());
        let g = 6 + 14 * n;
        group[g..g + 12].copy_from_slice(&bytes[dir..dir + 12]);
        group[g + 12..g + 14].copy_from_slice(&(n as u16 + 1).to_le_bytes());
    }
    Ok((group, images))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 拼一个两张图的 .ico：6 字节目录头 + 2 个 16 字节目录项 + 两段假图像数据。
    fn fake_ico(kind: u16, count: u16) -> Vec<u8> {
        let payloads: [&[u8]; 2] = [&[1, 2, 3, 4], &[9, 8, 7, 6, 5]];
        let mut b = Vec::new();
        b.extend_from_slice(&[0, 0]);
        b.extend_from_slice(&kind.to_le_bytes());
        b.extend_from_slice(&count.to_le_bytes());
        let mut offset = (6 + 16 * payloads.len()) as u32;
        for p in payloads {
            // 宽、高、色数、保留、planes、bitcount
            b.extend_from_slice(&[16, 16, 0, 0, 1, 0, 32, 0]);
            b.extend_from_slice(&(p.len() as u32).to_le_bytes());
            b.extend_from_slice(&offset.to_le_bytes());
            offset += p.len() as u32;
        }
        for p in payloads {
            b.extend_from_slice(p);
        }
        b
    }

    #[test]
    fn group_icon_relists_every_image_with_sequential_ids() {
        let (group, images) = parse_ico(&fake_ico(1, 2)).unwrap();
        assert_eq!(images, vec![vec![1, 2, 3, 4], vec![9, 8, 7, 6, 5]]);
        assert_eq!(group.len(), 6 + 14 * 2);
        assert_eq!(&group[0..6], &[0, 0, 1, 0, 2, 0]); // 类型 1，两张
        assert_eq!(&group[6..18], &[16, 16, 0, 0, 1, 0, 32, 0, 4, 0, 0, 0]); // 前 12 字节照抄目录项
        assert_eq!(&group[18..20], &[1, 0]); // 数据偏移换成 RT_ICON 的 ID
        assert_eq!(&group[20..32], &[16, 16, 0, 0, 1, 0, 32, 0, 5, 0, 0, 0]);
        assert_eq!(&group[32..34], &[2, 0]);
    }

    #[test]
    fn rejects_files_that_are_not_icons() {
        assert!(parse_ico(&[0, 0]).is_err()); // 太短
        assert!(parse_ico(&fake_ico(2, 2)).is_err()); // 类型 2 是光标
        assert!(parse_ico(&fake_ico(1, 0)).is_err()); // 没有图
        let mut truncated = fake_ico(1, 2);
        truncated.truncate(20); // 目录说有两张图，数据却没跟上
        assert!(parse_ico(&truncated).is_err());
    }
}
