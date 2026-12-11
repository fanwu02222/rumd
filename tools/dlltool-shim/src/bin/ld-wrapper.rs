//! rustc 链接器包装：最终链接改用工具链自带的 rust-lld（LLVM lld，MinGW 模式）。
//!
//! 为什么需要它：rustup GNU 工具链自带的 GNU ld 在合并 "lld 风格的短导入对象"（raw-dylib 导入库，
//! 由同目录的 dlltool 替代品生成）和 mingw 自带导入库时，会把同名 DLL 的第二组导入丢在导入目录
//! 之外，exe 启动后立刻崩溃（0xC0000005，发生在 main 之前）。lld 原生支持这两种格式，所以最终
//! 链接改用 lld。
//!
//! 为什么不直接把 rust-lld.exe 写进 Cargo 的 linker 配置：以 ld 风格调用 lld 时，CRT 启动对象和
//! mingw 库的搜索路径不能靠 target.<triple>.rustflags 全局加 —— 那会连带 proc-macro 的 DLL 链接
//! 一起加，造成重复符号。所以由本程序按链接类型区别对待：
//!   * 链接 exe：补 crt2.o、rsbegin.o、rsend.o（与 GNU ld 默认链接时相同的启动对象）；
//!   * 链接 DLL（参数里有 -shared 或 --dll）：补 dllcrt2.o；
//!   * 两种情况都补 -L <self-contained>，让 lld 找到 libkernel32.a / libmsvcrt.a 等。
//! rustc 已经传了的对象不重复加。
//!
//! sysroot 从 rustc 传来的参数里推导（其中一定有 <sysroot>/lib/rustlib/<triple>/... 形式的路径），
//! 推导不出来时依次退回 RUSTUP_HOME / RUSTUP_TOOLCHAIN 环境变量、`rustc --print sysroot`。
//! 可用环境变量 RUST_LLD 指定 rust-lld.exe 的路径；LD_WRAPPER_LOG 指定诊断日志文件（见 main 函数末尾）。
//!
//! 文件名必须含 "lld"（安装为 ld.lld.exe）：rustc 据此识别出这是 lld，并以 ld 风格调用它
//! （自动加上 -flavor gnu 等参数）。
//!
//! rustc 在参数很多时会把真正的链接参数写进一个响应文件（@path\linker-arguments）再传给链接器，
//! 所以本程序会先把响应文件展开，再判断链接类型、定位第一个输入文件。
//!
//! 除开头的 `-flavor gnu` 之外，传给 lld 的参数写在一个临时响应文件里（而不是放在命令行上），
//! 免得依赖一多就超过 Windows 命令行约 32K 字符的上限。
//!
//! 诊断信息用英文：这些文字会原样出现在 cargo 的输出里，而 Windows 控制台的代码页不一定是 UTF-8。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const TRIPLE: &str = "x86_64-pc-windows-gnu";

struct ToolDirs {
    sysroot: PathBuf,
    /// `<sysroot>/lib/rustlib/<triple>/lib`
    triple_lib: PathBuf,
    /// `<sysroot>/lib/rustlib/<triple>/lib/self-contained`
    self_contained: PathBuf,
}

impl ToolDirs {
    fn new(sysroot: PathBuf) -> Self {
        let triple_lib = sysroot.join("lib").join("rustlib").join(TRIPLE).join("lib");
        let self_contained = triple_lib.join("self-contained");
        ToolDirs { sysroot, triple_lib, self_contained }
    }
}

fn main() -> ExitCode {
    let args = expand_response_files(std::env::args_os().skip(1).collect());
    let is_dll = args.iter().any(|a| a == "-shared" || a == "--dll");
    let dirs = tool_dirs(&args);
    let lld = match find_lld(&dirs) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("ld-wrapper: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut cmd = Command::new(lld);
    // 补充的参数插在第一个输入文件之前：-flavor gnu 必须排在最前面，启动对象按惯例排在所有输入之前。
    let insert_at = first_input(&args);
    let mut all: Vec<OsString> = Vec::with_capacity(args.len() + 4);
    all.extend_from_slice(&args[..insert_at]);
    match &dirs {
        Ok(dirs) => {
            all.push(OsString::from(format!("-L{}", dirs.self_contained.display())));
            let objects: [PathBuf; 3] = if is_dll {
                [dirs.self_contained.join("dllcrt2.o"), Default::default(), Default::default()]
            } else {
                [
                    dirs.self_contained.join("crt2.o"),
                    dirs.triple_lib.join("rsbegin.o"),
                    dirs.triple_lib.join("rsend.o"),
                ]
            };
            for obj in objects.into_iter().filter(|p| !p.as_os_str().is_empty()) {
                if args.iter().any(|a| Path::new(a).file_name() == obj.file_name()) {
                    continue; // rustc 已经传了这个启动对象
                }
                if obj.is_file() {
                    all.push(obj.into_os_string());
                } else {
                    eprintln!("ld-wrapper: warning: startup object not found: {}", obj.display());
                }
            }
        }
        Err(e) => eprintln!("ld-wrapper: warning: {e}"),
    }
    all.extend_from_slice(&args[insert_at..]);
    // 参数写进响应文件再传给 lld：Windows 的命令行上限约 32K 字符，依赖一多就会超
    // （os error 206）。写不了响应文件时退回命令行。
    // -flavor gnu 必须留在命令行上：lld 的通用入口在展开响应文件之前就靠它判断风格。
    let flavor_end = all.iter().position(|a| a == "-flavor").map_or(0, |i| (i + 2).min(all.len()));
    let response = write_response_file(&all[flavor_end..]);
    cmd.args(&all[..flavor_end]);
    match &response {
        Ok(path) => {
            cmd.arg(format!("@{}", path.to_string_lossy()));
        }
        Err(e) => {
            eprintln!("ld-wrapper: warning: cannot write a response file ({e}); passing arguments on the command line");
            cmd.args(&all[flavor_end..]);
        }
    }
    // 诊断：把环境变量 LD_WRAPPER_LOG 设为一个文件路径时，最终传给 lld 的完整命令行会追加写入该文件。
    if let Some(path) = std::env::var_os("LD_WRAPPER_LOG") {
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            use std::io::Write;
            let _ = writeln!(file, "=== {}", cmd.get_program().to_string_lossy());
            for arg in &all {
                let _ = writeln!(file, "{}", arg.to_string_lossy());
            }
        }
    }
    let status = cmd.status();
    // 用响应文件时 lld 已经退出，参数日志照旧写命令行内容（见上面的诊断）。
    if let Ok(path) = &response {
        let _ = std::fs::remove_file(path);
    }
    match status {
        Ok(status) => match status.code() {
            Some(code) => ExitCode::from(code as u8),
            None => ExitCode::FAILURE,
        },
        Err(e) => {
            eprintln!("ld-wrapper: failed to run lld: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 展开 rustc 传来的响应文件（\@path）：文件里每行一个参数，行尾的反斜杠表示续行。
/// 其余参数原样保留。读不了的文件留给 lld 自己去报错。
fn expand_response_files(args: Vec<OsString>) -> Vec<OsString> {
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        let Some(text) = arg.to_str() else {
            out.push(arg);
            continue;
        };
        if text.starts_with('@') && !text.starts_with("@@") {
            match std::fs::read_to_string(text.trim_start_matches('@')) {
                Ok(contents) => out.extend(parse_response_file(&contents)),
                Err(_) => out.push(arg),
            }
        } else {
            out.push(arg);
        }
    }
    out
}

/// 解析响应文件内容：空白分隔，支持双引号字符串（引号内可以有空格）。
/// 反斜杠是路径分隔符而不是转义符，只有紧跟在引号前的反斜杠（\\"）才让引号成为普通字符。
/// 引号内的换行是 rustc 为了可读性插入的，不属于参数。
fn parse_response_file(contents: &str) -> Vec<OsString> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for ch in contents.chars() {
        if quoted {
            match ch {
                '"' => quoted = false,
                '\n' | '\r' => {}
                _ => current.push(ch),
            }
        } else {
            match ch {
                '"' => quoted = true,
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        out.push(OsString::from(std::mem::take(&mut current)));
                    }
                }
                _ => current.push(ch),
            }
        }
    }
    if !current.is_empty() {
        out.push(OsString::from(current));
    }
    out
}

/// 把参数写进临时目录里的一个响应文件，返回文件路径。每个参数占一行、放在双引号里。
///
/// lld 的 GNU 风格用 LLVM 的规则解析响应文件：双引号字符串里 \\ 和 \" 是转义，
/// 其它反斜杠原样保留。所以这里把反斜杠加倍、引号转义。含换行或不是 UTF-8 的参数没法写进去，
/// 这种情况返回 Err（调用方退回命令行）。
fn write_response_file(args: &[OsString]) -> Result<PathBuf, String> {
    use std::io::Write;

    let mut text = String::with_capacity(args.len() * 64);
    for arg in args {
        let Some(arg) = arg.to_str() else { return Err("argument is not valid UTF-8".into()) };
        if arg.contains(['\n', '\r']) {
            return Err("argument contains a newline".into());
        }
        text.push('"');
        for ch in arg.chars() {
            match ch {
                '"' => text.push_str("\\\""),
                '\\' => text.push_str("\\\\"),
                _ => text.push(ch),
            }
        }
        text.push('"');
        text.push('\n');
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let path = std::env::temp_dir().join(format!("rumd-ld-wrapper-{}-{nanos}.rsp", std::process::id()));
    let mut file = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    drop(file);
    Ok(path)
}

/// lld 的 GNU 风格里，后面跟一个独立参数作为值的选项.
const OPTIONS_WITH_VALUE: &[&str] = &[
    "-flavor", "-m", "-o", "-e", "-L", "-l", "-u", "-T", "-I", "-R", "-y", "-z", "-soname", "--script",
    "--entry", "--output", "--out-implib", "--exclude-libs", "--version-script", "--rpath",
];

/// 第一个输入文件（对象、归档、.def 或 @响应文件）在参数里的下标；找不到时为参数个数。
fn first_input(args: &[OsString]) -> usize {
    let mut expect_value = false;
    for (i, arg) in args.iter().enumerate() {
        if expect_value {
            expect_value = false;
        } else {
            let Some(text) = arg.to_str() else { return i };
            if text.starts_with('@') {
                return i;
            }
            if OPTIONS_WITH_VALUE.contains(&text) {
                expect_value = true;
            } else if !text.starts_with('-') {
                return i;
            }
        }
    }
    args.len()
}

/// 找到工具链目录：先看链接参数里的 `<sysroot>/lib/rustlib/<triple>/...` 路径，再退回环境变量和 rustc。
fn tool_dirs(args: &[OsString]) -> Result<ToolDirs, String> {
    for arg in args {
        if let Some(dirs) = dirs_from_path(&arg.to_string_lossy()) {
            return Ok(dirs);
        }
    }
    let rustup_home: Option<PathBuf> = match std::env::var_os("RUSTUP_HOME") {
        Some(home) => Some(PathBuf::from(home)),
        None => std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join(".rustup")),
    };
    if let (Some(home), Some(toolchain)) = (rustup_home, std::env::var_os("RUSTUP_TOOLCHAIN")) {
        let dirs = ToolDirs::new(home.join("toolchains").join(toolchain));
        if dirs.self_contained.join("crt2.o").is_file() {
            return Ok(dirs);
        }
    }
    let output = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .map_err(|e| format!("running `rustc --print sysroot`: {e}"))?;
    if !output.status.success() {
        return Err("`rustc --print sysroot` failed".into());
    }
    Ok(ToolDirs::new(PathBuf::from(String::from_utf8_lossy(&output.stdout).trim())))
}

/// 从 `<sysroot>/lib/rustlib/<triple>/...` 形式的路径里推导工具目录（参数可能带 -L 之类的前缀）。
fn dirs_from_path(text: &str) -> Option<ToolDirs> {
    let parts: Vec<&str> = text.split(['\\', '/']).collect();
    let index = (0..parts.len().saturating_sub(1))
        .find(|&i| parts[i].eq_ignore_ascii_case("rustlib") && i >= 2 && parts[i - 1].eq_ignore_ascii_case("lib"))?;
    let triple = parts[index + 1];
    if !triple.contains('-') {
        return None;
    }
    let mut sysroot: PathBuf = parts[..index - 1].iter().collect();
    if text.starts_with("\\\\") {
        // UNC 路径：按分隔符切分后开头的两个空段丢了，补回来。
        sysroot = PathBuf::from("\\\\").join(sysroot);
    }
    let dirs = ToolDirs::new(sysroot);
    dirs.self_contained.join("crt2.o").is_file().then_some(dirs)
}

fn find_lld(dirs: &Result<ToolDirs, String>) -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("RUST_LLD") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
    }
    if let Ok(dirs) = dirs {
        let path = dirs.sysroot.join("lib").join("rustlib").join(TRIPLE).join("bin").join("rust-lld.exe");
        if path.is_file() {
            return Ok(path);
        }
    }
    Err("rust-lld.exe not found; set the RUST_LLD environment variable to its full path".into())
}