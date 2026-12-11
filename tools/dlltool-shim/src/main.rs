//! `dlltool` 的最小替代品，只服务于 rustc 在 x86_64-pc-windows-gnu 上的导入库生成。
//!
//! 背景：rustc 遇到 `#[link(kind = "raw-dylib")]`（`windows` crate 0.62 起广泛使用）时，会调用
//! `dlltool -d <def> -D <dll> -l <lib> -m <machine> ...` 现场生成导入库。这是 Rust 的已知缺陷
//! （rust-lang/rust#103939）：rustup 的 GNU 工具链既不把 dlltool 放进 PATH，它自带的 GNU dlltool
//! 还依赖工具链里根本不存在的汇编器 `as`，所以缺一不可的全套环境在纯净机器上跑不通。
//!
//! 解决：LLVM 的 lld-link 可以直接由 .def 文件生成等价的导入库，不需要汇编器。本程序把 dlltool
//! 的参数翻译成一次 lld-link 调用。用法：把本程序所在的目录放到 PATH 最前面（名字必须是 dlltool.exe）。
//! 可用环境变量 `RUST_LLD_LINK` 指定 rust-lld.exe / lld-link.exe 的路径。

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("dlltool-shim: {e}");
            ExitCode::FAILURE
        }
    }
}

/// 解析 dlltool 参数：需要值的选项把值取走，其余忽略。
fn parse(args: &[String]) -> Result<(Option<PathBuf>, String, Option<PathBuf>, String), String> {
    let (mut def, mut dll, mut lib, mut machine) = (None, String::new(), None, String::new());
    let takes_value = [
        "-d", "--input-def", "-D", "--dllname", "-l", "--output-lib", "-m", "--machine", "-f",
        "--as-flags", "-S", "--as", "-t", "--temp-prefix", "-L", "--linker",
    ];
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if takes_value.contains(&a) {
            let v = args.get(i + 1).ok_or_else(|| format!("选项 {a} 缺少参数"))?;
            match a {
                "-d" | "--input-def" => def = Some(PathBuf::from(v)),
                "-D" | "--dllname" => dll = v.clone(),
                "-l" | "--output-lib" => lib = Some(PathBuf::from(v)),
                "-m" | "--machine" => machine = v.clone(),
                _ => {}
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    Ok((def, dll, lib, machine))
}

fn find_lld_link() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RUST_LLD_LINK") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    // rustc 的 sysroot 里一定带着 rust-lld
    if let Ok(out) = Command::new("rustc").args(["--print", "sysroot"]).output() {
        if out.status.success() {
            let sysroot = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let p = Path::new(&sysroot).join("lib/rustlib/x86_64-pc-windows-gnu/bin/rust-lld.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .flat_map(|d| [d.join("lld-link.exe"), d.join("rust-lld.exe")])
            .find(|p| p.is_file())
    })
}

fn run() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (def, dll, lib, machine) = parse(&args)?;
    let def = def.ok_or("缺少 -d <def 文件>")?;
    let lib = lib.ok_or("缺少 -l <输出导入库>")?;
    let mach = match machine.trim() {
        m if m.contains("x86-64") || m.contains("x86_64") || m.is_empty() => "X64",
        m if m.contains("aarch64") || m.contains("arm64") => "ARM64",
        m if m.contains("i386") || m.contains("x86") => "X86",
        other => return Err(format!("不支持的机器类型: {other}")),
    };

    // DLL 名以 -D 为准：去掉 def 里原有的 LIBRARY/NAME 行，换成我们自己的
    let text = std::fs::read_to_string(&def).map_err(|e| format!("读取 {} 失败: {e}", def.display()))?;
    let def_text = if dll.is_empty() {
        text
    } else {
        let is_lib_line = |t: &str| {
            t.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("LIBRARY"))
                || (t.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("NAME"))
                    && !t.get(4..5).is_some_and(|c| c.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())))
        };
        let mut body = String::new();
        for line in text.lines() {
            if !is_lib_line(line.trim_start()) {
                body.push_str(line);
                body.push('\n');
            }
        }
        format!("LIBRARY \"{dll}\"\n{body}")
    };

    let dir = match lib.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 {} 失败: {e}", dir.display()))?;
    let pid = std::process::id();
    let tmp_def = dir.join(format!("dlltool-shim-{pid}.def"));
    let tmp_dll = dir.join(format!("dlltool-shim-{pid}.dll"));
    std::fs::write(&tmp_def, def_text).map_err(|e| format!("写入 {} 失败: {e}", tmp_def.display()))?;
    let _ = std::fs::remove_file(&tmp_dll);

    let lld = find_lld_link().ok_or("找不到 rust-lld.exe / lld-link.exe，可用环境变量 RUST_LLD_LINK 指定")?;
    let mut cmd = Command::new(&lld);
    if lld.file_name().is_some_and(|n| n.to_string_lossy().starts_with("rust-lld")) {
        cmd.args(["-flavor", "link"]);
    }
    let arg = |k: &str, v: &Path| format!("{k}{}", v.display());
    cmd.args(["/NOLOGO", "/DLL", "/NOENTRY"])
        .arg(format!("/MACHINE:{mach}"))
        .arg(arg("/DEF:", &tmp_def))
        .arg(arg("/OUT:", &tmp_dll))
        .arg(arg("/IMPLIB:", &lib))
        .args(["/NODEFAULTLIB", "/INCREMENTAL:NO"]);
    let status = cmd.status().map_err(|e| format!("运行 {} 失败: {e}", lld.display()))?;
    let _ = std::fs::remove_file(&tmp_def);
    let _ = std::fs::remove_file(&tmp_dll);
    if !status.success() {
        return Ok(ExitCode::FAILURE);
    }
    if !lib.is_file() {
        return Err(format!("lld-link 没有生成 {}", lib.display()));
    }
    Ok(ExitCode::SUCCESS)
}
