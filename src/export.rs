//! 导出：自包含的 HTML（内嵌样式和本地图片），以及 PDF（调用系统自带的 Edge 无头打印）。

use std::fs;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::code_highlight::{self, Kind};
use crate::config::{ThemeMode, ThemePreset};
use crate::inline;

/// 导出选项。
#[derive(Clone, Debug)]
pub struct Options {
    /// 文档标题（`<title>`）
    pub title: String,
    pub theme: ThemePreset,
    /// 把本地图片内嵌进 HTML。导出 PDF 时一律内嵌。
    pub embed_images: bool,
    /// 文档所在目录，用来解析相对路径的图片
    pub dir: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options { title: String::from("未命名"), theme: ThemePreset::Light, embed_images: true, dir: None }
    }
}

/// 找不到 Edge 时的提示。
pub const BROWSER_MISSING: &str = "没有找到 Microsoft Edge，无法直接生成 PDF。可以先导出 HTML，再用浏览器的“打印 → 另存为 PDF”。";

/// 等浏览器打印的最长时间。超过就结束它并报错，免得调用方一直等下去。
const PDF_TIMEOUT: Duration = Duration::from_secs(120);

/// 生成完整的 HTML 文档。
pub fn html(markdown: &str, opts: &Options) -> String {
    let body = render_body(markdown, opts);
    let dark = opts.theme.mode() == ThemeMode::Dark;
    // 只有用到公式时才加载 MathJax（离线时公式按原样显示，不影响其它内容）
    let math = if body.contains("class=\"math") { MATHJAX } else { "" };
    let mut out = String::with_capacity(body.len() + 8 * 1024);
    let _ = write!(
        out,
        "<!DOCTYPE html>\n<html lang=\"zh-CN\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>{}\n{}</style>\n{}\n</head>\n<body class=\"{}\">\n<main>\n{}\n</main>\n<footer>由 rumd 导出</footer>\n</body>\n</html>\n",
        escape(&opts.title),
        CSS,
        if dark { CSS_DARK } else { "" },
        math,
        if dark { "dark" } else { "light" },
        body
    );
    out
}

/// 正文：Markdown -> HTML 片段。
fn render_body(markdown: &str, opts: &Options) -> String {
    let mut body = String::with_capacity(markdown.len() * 2 + 1024);
    let parser = pulldown_cmark::Parser::new_ext(markdown, inline::parser_options());
    pulldown_cmark::html::push_html(&mut body, parser);
    let body = highlight_code(&body);
    if opts.embed_images { embed_images(&body, opts.dir.as_deref()) } else { body }
}

/// 给代码块里的记号加上着色用的 class。
///
/// pulldown-cmark 输出的是 `<pre><code class="language-xxx">…</code></pre>`，内容已经转义过；
/// 这里把内容还原、按语言切分成记号、再转义回去并包上 `<span class="tok-…">`。
fn highlight_code(html: &str) -> String {
    const OPEN: &str = "<pre><code";
    const CLOSE: &str = "</code></pre>";
    let mut out = String::with_capacity(html.len() + 1024);
    let mut rest = html;
    while let Some(start) = rest.find(OPEN) {
        // 开始标签自己的 “>” 在哪（要跳过 <pre> 的那个）
        let tag_at = start + OPEN.len();
        let Some(tag_end) = rest[tag_at..].find('>').map(|at| tag_at + at + 1) else { break };
        // 对应的收尾标签在哪
        let Some(code_end) = rest[tag_end..].find(CLOSE).map(|at| tag_end + at) else { break };
        let code_start = tag_end;
        let tag = &rest[start..code_start];
        let lang = tag.split("language-").nth(1).and_then(|tail| tail.split(['"', '>']).next()).unwrap_or("");
        let code = unescape(&rest[code_start..code_end]);
        out.push_str(&rest[..code_start]);
        let mut colored = String::with_capacity(code.len() * 2);
        code_highlight::tokenize(&code, lang, |token, kind| {
            let class = match kind {
                Kind::Plain => "",
                Kind::Comment => "tok-c",
                Kind::String => "tok-s",
                Kind::Number => "tok-n",
                Kind::Keyword => "tok-k",
            };
            if class.is_empty() {
                colored.push_str(&escape(token));
            } else {
                let _ = write!(colored, "<span class=\"{}\">{}</span>", class, escape(token));
            }
        });
        out.push_str(&colored);
        out.push_str(CLOSE);
        rest = &rest[code_end + CLOSE.len()..];
    }
    out.push_str(rest);
    out
}

/// 把 HTML 实体还原成字符（只处理 pulldown-cmark 会生成的那几种）。
fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let (entity, len) = if tail.starts_with("&amp;") {
            ('&', 5)
        } else if tail.starts_with("&lt;") {
            ('<', 4)
        } else if tail.starts_with("&gt;") {
            ('>', 4)
        } else if tail.starts_with("&quot;") {
            ('"', 6)
        } else if tail.starts_with("&#39;") {
            ('\'', 5)
        } else {
            ('&', 1)
        };
        out.push(entity);
        rest = &tail[len..];
    }
    out.push_str(rest);
    out
}

/// 把指向本地图片的 `src` 换成 data URI。
fn embed_images(html: &str, dir: Option<&Path>) -> String {
    const MARK: &str = "<img src=\"";
    let mut out = String::with_capacity(html.len() + 16 * 1024);
    let mut rest = html;
    while let Some(start) = rest.find(MARK) {
        let src_start = start + MARK.len();
        let Some(end) = rest[src_start..].find('"').map(|at| src_start + at) else { break };
        let url = unescape(&rest[src_start..end]);
        out.push_str(&rest[..src_start]);
        match load_image(&url, dir) {
            Some((mime, bytes)) => {
                out.push_str("data:");
                out.push_str(mime);
                out.push_str(";base64,");
                base64(&bytes, &mut out);
            }
            None => out.push_str(&rest[src_start..end]),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// 读取 `url` 指向的本地图片，返回 (MIME 类型, 内容)。网络地址、找不到的文件都返回 None。
fn load_image(url: &str, dir: Option<&Path>) -> Option<(&'static str, Vec<u8>)> {
    if url.contains("://") || url.starts_with("data:") || url.starts_with('#') {
        return None;
    }
    // 去掉 `#片段` 和百分号转义
    let path_part = url.split('#').next().unwrap_or("");
    let decoded = percent_decode(path_part);
    let path = Path::new(&decoded);
    let full: PathBuf = if path.is_absolute() { path.to_path_buf() } else { dir?.join(path) };
    if !crate::images::is_image_path(&full) {
        return None;
    }
    let bytes = fs::read(&full).ok()?;
    // 超过 20 MB 的文件不内嵌，原样保留链接
    if bytes.len() > 20 * 1024 * 1024 {
        return None;
    }
    let ext = full.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" | "apng" => "image/png",
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return None,
    };
    Some((mime, bytes))
}

/// 解码 URL 里的 `%XX`。
pub(crate) fn percent_decode(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(b) = hex {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 标准的 base64 编码（带 `=` 补齐），追加到 `out`。
pub fn base64(bytes: &[u8], out: &mut String) {
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(BASE64[(n >> 18) as usize & 63] as char);
        out.push(BASE64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { BASE64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { BASE64[n as usize & 63] as char } else { '=' });
    }
}

/// 转义 HTML 特殊字符。
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// 导出 PDF：先生成 HTML，再用系统自带的 Edge 以无头模式打印。
///
/// 找不到 Edge 时返回 `Err`，调用方可以退回成“导出 HTML，由用户在浏览器里打印”。
/// 这个函数会阻塞到打印结束（最长两分钟），界面上调用时要放到后台线程里。
pub fn pdf(markdown: &str, opts: &Options, pdf_path: &Path) -> Result<(), String> {
    let browser = find_edge().ok_or_else(|| BROWSER_MISSING.to_owned())?;
    // PDF 里的相对路径图片解析不到，所以一律内嵌
    let mut opts = opts.clone();
    opts.embed_images = true;
    print_with_browser(&browser, &html(markdown, &opts), pdf_path)
}

/// 把一份完整的 HTML 交给浏览器打印成 PDF。
fn print_with_browser(browser: &Path, document: &str, pdf_path: &Path) -> Result<(), String> {
    let temp_dir = temp_dir();
    fs::create_dir_all(&temp_dir).map_err(|e| format!("无法创建临时目录 {}：{e}", temp_dir.display()))?;
    let stem = pdf_path.file_stem().and_then(|s| s.to_str()).unwrap_or("rumd-export");
    let html_path = temp_dir.join(format!("{}-{}.html", safe_name(stem), std::process::id()));
    fs::write(&html_path, document).map_err(|e| format!("无法写入 {}：{e}", html_path.display()))?;
    let profile_dir = temp_dir.join(format!("edge-profile-{}", std::process::id()));
    let result = run_print(browser, &html_path, &profile_dir, pdf_path);
    let _ = fs::remove_file(&html_path);
    let _ = fs::remove_dir_all(&profile_dir);
    result
}

/// 启动浏览器，等它退出或者超时。
fn run_print(browser: &Path, html_path: &Path, profile_dir: &Path, pdf_path: &Path) -> Result<(), String> {
    let spawned = Command::new(browser)
        .args(["--headless", "--disable-gpu", "--no-first-run", "--no-pdf-header-footer"])
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg(format!("--print-to-pdf={}", pdf_path.display()))
        .arg(html_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut child| {
            let start = Instant::now();
            loop {
                match child.try_wait()? {
                    Some(status) => return Ok(status),
                    None if start.elapsed() < PDF_TIMEOUT => std::thread::sleep(Duration::from_millis(100)),
                    None => {
                        kill_tree(&mut child);
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "printing took too long"));
                    }
                }
            }
        });
    interpret(spawned, pdf_path)
}

/// 结束这次启动的浏览器。它还会拉起渲染、GPU 之类的子进程，所以整棵树一起结束。
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// 把浏览器的退出情况翻译成结果。
fn interpret(status: io::Result<ExitStatus>, pdf_path: &Path) -> Result<(), String> {
    match status {
        Ok(status) if status.success() && pdf_path.exists() => Ok(()),
        Ok(status) => Err(format!(
            "浏览器没有生成 PDF（退出码 {}）。如果目标文件正被别的程序打开，请先关闭它再试。",
            status.code().unwrap_or(-1)
        )),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            Err(format!("浏览器在 {} 秒内没有完成打印，已放弃。", PDF_TIMEOUT.as_secs()))
        }
        Err(e) => Err(format!("无法启动浏览器：{e}")),
    }
}

/// 依次找 Edge 的安装位置。
fn find_edge() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles", "LocalAppData"] {
        if let Some(dir) = std::env::var_os(var) {
            let dir = PathBuf::from(dir);
            candidates.push(dir.join(r"Microsoft\Edge\Application\msedge.exe"));
            candidates.push(dir.join(r"Microsoft\Edge Beta\Application\msedge.exe"));
            candidates.push(dir.join(r"Microsoft\Edge Dev\Application\msedge.exe"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// 临时目录：%TEMP%\rumd。
fn temp_dir() -> PathBuf {
    std::env::temp_dir().join("rumd")
}

/// 去掉文件名里不能用的字符。
fn safe_name(name: &str) -> String {
    name.chars().map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c }).take(60).collect()
}

const MATHJAX: &str = "<script>\nwindow.MathJax = { tex: { inlineMath: [['\\\\(', '\\\\)']], displayMath: [['\\\\[', '\\\\]']] }, svg: { fontCache: 'global' } };\n</script>\n<script async src=\"https://cdn.jsdelivr.net/npm/mathjax@3/es5/tex-svg.js\"></script>\n";

const CSS: &str = r#":root { color-scheme: light; }
html { -webkit-text-size-adjust: 100%; }
body {
  margin: 0 auto; padding: 48px 24px 64px; max-width: 860px;
  color: #24292f; background: #ffffff;
  font-family: "Segoe UI", "Microsoft YaHei", "PingFang SC", "Hiragino Sans GB", "Noto Sans CJK SC", sans-serif;
  font-size: 16px; line-height: 1.75;
  -webkit-font-smoothing: antialiased;
}
h1, h2, h3, h4, h5, h6 { line-height: 1.35; margin: 1.8em 0 0.7em; font-weight: 600; }
h1 { font-size: 1.9em; padding-bottom: 0.3em; border-bottom: 1px solid #d0d7de; }
h2 { font-size: 1.5em; padding-bottom: 0.3em; border-bottom: 1px solid #d8dee4; }
h3 { font-size: 1.25em; }
h4 { font-size: 1.1em; }
h5, h6 { font-size: 1em; }
h6 { color: #57606a; }
p { margin: 0 0 1em; text-align: justify; }
a { color: #0969da; text-decoration: none; }
a:hover { text-decoration: underline; }
strong { font-weight: 600; }
del { color: #8c959f; }
blockquote { margin: 1em 0; padding: 0.2em 1em; color: #57606a; border-left: 0.25em solid #d0d7de; background: #f6f8fa; border-radius: 0 4px 4px 0; }
blockquote p:last-child { margin-bottom: 0; }
ul, ol { padding-left: 1.8em; margin: 0 0 1em; }
li + li { margin-top: 0.25em; }
li > p { margin-bottom: 0.4em; }
li.task-list-item { list-style: none; margin-left: -1.4em; }
input[type="checkbox"] { margin-right: 0.5em; vertical-align: -0.1em; }
hr { border: 0; border-top: 1px solid #d8dee4; margin: 2em 0; }
img { max-width: 100%; height: auto; border-radius: 4px; }
table { border-collapse: collapse; width: auto; max-width: 100%; margin: 1em 0; display: block; overflow-x: auto; font-size: 0.95em; }
th, td { border: 1px solid #d0d7de; padding: 6px 13px; }
th { background: #f6f8fa; font-weight: 600; }
tbody tr:nth-child(2n) { background: #f6f8fa; }
code { font-family: "Cascadia Code", Consolas, "JetBrains Mono", Menlo, monospace; font-size: 0.88em; }
:not(pre) > code { background: #eff1f3; padding: 0.2em 0.4em; border-radius: 4px; color: #cf222e; }
pre { background: #f6f8fa; border: 1px solid #e5e9ee; border-radius: 6px; padding: 14px 16px; overflow-x: auto; line-height: 1.55; margin: 1em 0; }
pre code { background: none; padding: 0; color: #1f2328; font-size: 0.88em; }
.tok-c { color: #6e7781; font-style: italic; }
.tok-s { color: #0a3069; }
.tok-n { color: #0550ae; }
.tok-k { color: #cf222e; }
.footnote-definition { font-size: 0.9em; color: #57606a; }
footer { margin-top: 4em; padding-top: 1em; border-top: 1px solid #e5e9ee; color: #8c959f; font-size: 0.8em; }
body.dark { color-scheme: dark; }
"#;

const CSS_DARK: &str = r#"body { color: #c9d1d9; background: #0d1117; }
h1, h2 { border-color: #30363d; }
h6, blockquote { color: #8b949e; }
blockquote { background: #161b22; border-left-color: #30363d; }
a { color: #58a6ff; }
del { color: #6e7681; }
hr { border-color: #21262d; }
th, td { border-color: #30363d; }
th, tbody tr:nth-child(2n) { background: #161b22; }
:not(pre) > code { background: #292f36; color: #ff7b72; }
pre { background: #161b22; border-color: #21262d; }
pre code { color: #c9d1d9; }
.tok-c { color: #8b949e; }
.tok-s { color: #a5d6ff; }
.tok-n { color: #79c0ff; }
.tok-k { color: #ff7b72; }
footer { border-color: #21262d; }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn body(md: &str) -> String {
        html(md, &Options { title: "T".into(), embed_images: false, ..Options::default() })
    }

    /// 断言失败时只打印正文，不打印整页样式表。
    fn tail(html: &str) -> &str {
        html.split_once("<main>").map_or(html, |(_, rest)| rest)
    }

    #[test]
    fn wraps_a_document() {
        let out = body("# 你好\n\n world");
        assert!(out.starts_with("<!DOCTYPE html>"));
        assert!(out.contains("<title>T</title>"));
        assert!(out.contains("<h1>你好</h1>"));
        assert!(out.contains("<p>world</p>"));
        assert!(out.trim_end().ends_with("</html>"));
        // 正文里不再重复一个文档标题
        assert_eq!(out.matches("<h1>").count(), 1);
    }

    #[test]
    fn highlights_code_tokens_and_escapes_them() {
        let out = body("```rust\nfn compare(a: &str, b: &str) -> bool { a < b }\n```\n");
        let code = out.find("<pre><code").map(|at| &out[at..(at + 700).min(out.len())]).unwrap_or_default();
        assert!(code.starts_with("<pre><code class=\"language-rust\">"), "{code}");
        assert!(code.contains("<span class=\"tok-k\">fn</span>"), "{code}");
        assert!(code.contains("compare"), "{code}");
        // 记号之间会被 <span> 隔开，所以只能查转义后的尖括号本身
        assert!(code.contains("&lt;"), "must stay escaped: {code}");
        assert!(out.contains("\n</code></pre>"), "{out}");
        assert!(!out.contains("a < b"), "raw code must never leak into the markup");
    }

    #[test]
    fn code_without_a_language_stays_intact() {
        let out = body("```\n<tag> & \"quote\"\n```\n");
        // 没有语言时 pulldown-cmark 不给 class，内容照样要转义
        assert!(out.contains("<pre><code>&lt;tag&gt; &amp; "), "{out}");
        assert!(out.contains("&quot;quote&quot;"), "{out}");
        assert!(out.contains("\n</code></pre>"), "{out}");
        assert!(!out.contains("<tag>"), "{out}");
        // 看起来像 HTML 标签的尖括号会被当成内联 HTML 原样保留；不构成标签的才转义
        let inline = body("a < b & c");
        assert!(inline.contains("<p>a &lt; b &amp; c</p>"), "{}", tail(&inline));
    }

    #[test]
    fn two_code_blocks_are_both_processed() {
        let out = body("```rust\nfn a() {}\n```\n\ntext\n\n```\nlet x;\n```\n");
        assert_eq!(out.matches("<pre><code").count(), 2);
        assert_eq!(out.matches("</code></pre>").count(), 2);
        assert!(out.contains("<p>text</p>"));
        assert!(out.contains("</code></pre>\n<p>text</p>\n<pre><code"), "{out}");
    }

    #[test]
    fn math_loads_mathjax_only_when_used() {
        assert!(!body("plain text").contains("MathJax"));
        assert!(body("$$\na = b\n$$").contains("MathJax"));
        assert!(body("$x$").contains("MathJax"));
    }

    #[test]
    fn theme_picks_a_stylesheet() {
        let light = body("x");
        let dark = html("x", &Options { theme: ThemePreset::Dark, ..Options::default() });
        assert!(light.contains("<body class=\"light\">"));
        assert!(dark.contains("<body class=\"dark\">"));
        assert!(dark.contains("#0d1117"));
        assert!(!light.contains("#0d1117"));
    }

    #[test]
    fn title_is_escaped() {
        let out = html("x", &Options { title: "<b> & \"co\"".into(), ..Options::default() });
        assert!(out.contains("<title>&lt;b&gt; &amp; &quot;co&quot;</title>"), "{out}");
        assert!(!out.contains("<title><b>"));
    }

    #[test]
    fn base64_matches_the_standard() {
        let mut got = String::new();
        base64(b"", &mut got);
        assert_eq!(got, "");
        base64(b"f", &mut got);
        assert_eq!(got, "Zg==");
        got.clear();
        base64(b"fo", &mut got);
        assert_eq!(got, "Zm8=");
        got.clear();
        base64(b"foo", &mut got);
        assert_eq!(got, "Zm9v");
        got.clear();
        base64(b"foob", &mut got);
        assert_eq!(got, "Zm9vYg==");
        got.clear();
        base64(b"fooba", &mut got);
        assert_eq!(got, "Zm9vYmE=");
        got.clear();
        base64(b"foobar", &mut got);
        assert_eq!(got, "Zm9vYmFy");
    }

    #[test]
    fn unescape_and_percent_decode() {
        assert_eq!(unescape("a &amp; b &lt;c&gt; &quot;d&quot; &#39;e&#39; &copy;"), "a & b <c> \"d\" 'e' &copy;");
        assert_eq!(unescape("no entities"), "no entities");
        assert_eq!(percent_decode("%E4%BD%A0%E5%A5%BD.png"), "你好.png");
        assert_eq!(percent_decode("a%2Fb%zz"), "a/b%zz");
        assert_eq!(percent_decode("no-escapes"), "no-escapes");
    }

    #[test]
    fn embeds_a_local_image_as_a_data_uri() {
        let dir = std::env::temp_dir().join(format!("rumd-export-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // 一段以 PNG 文件头开头的内容（这里只看导出逻辑，不需要是合法图片）
        let png: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        fs::write(dir.join("pic.png"), png).unwrap();
        fs::write(dir.join("notes.txt"), b"not an image").unwrap();
        let opts = Options { dir: Some(dir.clone()), ..Options::default() };
        let out = html(
            "![alt](pic.png) ![x](https://example.com/a.png) ![y](missing.png) ![z](notes.txt)",
            &opts,
        );
        let _ = fs::remove_dir_all(&dir);
        // 89 50 4E 47 0D 0A 1A 0A -> iVBORw0KGgoA
        assert!(out.contains("<img src=\"data:image/png;base64,iVBORw0KGgoA"), "local image must be embedded: {out}");
        assert!(out.contains("src=\"https://example.com/a.png\""), "remote images are left alone");
        assert!(out.contains("src=\"missing.png\""), "missing files are left alone");
        assert!(out.contains("src=\"notes.txt\""), "non-image files are left alone");
        assert_eq!(out.matches("data:image").count(), 1);
    }

    #[test]
    fn print_without_a_browser_reports_a_clear_error() {
        // 不启动真实浏览器：只测“浏览器程序不存在”这条路径
        fs::create_dir_all(temp_dir()).unwrap();
        let missing = temp_dir().join("rumd-no-such-browser").join("msedge.exe");
        let target = std::env::temp_dir().join(format!("rumd-print-test-{}.pdf", std::process::id()));
        let _ = fs::remove_file(&target);
        let err = print_with_browser(&missing, "<p>x</p>", &target).unwrap_err();
        assert!(err.starts_with("无法启动浏览器"), "{err}");
        assert!(!target.exists());
        // 临时 HTML 已经清掉
        let leftovers: Vec<String> = fs::read_dir(temp_dir())
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with("rumd-print-test-"))
                    .collect()
            })
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    fn exit_status(code: i32) -> ExitStatus {
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            ExitStatus::from_raw(code as u32)
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::process::ExitStatusExt;
            ExitStatus::from_raw(code)
        }
    }

    #[test]
    fn interprets_the_browser_exit() {
        let target = std::env::temp_dir().join(format!("rumd-interpret-test-{}.pdf", std::process::id()));
        let _ = fs::remove_file(&target);
        // 退出成功但文件没生成：不算成功
        assert!(interpret(Ok(exit_status(0)), &target).unwrap_err().contains("没有生成 PDF"));
        fs::write(&target, b"%PDF-1.4").unwrap();
        assert!(interpret(Ok(exit_status(0)), &target).is_ok());
        // 退出码非零：即使文件在也不算成功
        assert!(interpret(Ok(exit_status(3)), &target).unwrap_err().contains("退出码 3"));
        assert!(interpret(Err(io::Error::new(io::ErrorKind::TimedOut, "t")), &target).unwrap_err().contains("没有完成打印"));
        assert!(interpret(Err(io::Error::new(io::ErrorKind::NotFound, "x")), &target).unwrap_err().starts_with("无法启动浏览器"));
        let _ = fs::remove_file(&target);
    }

    #[test]
    fn finds_a_real_edge_only_when_it_exists() {
        if let Some(edge) = find_edge() {
            assert!(edge.is_file());
            assert!(edge.ends_with("msedge.exe"));
        }
    }

    #[test]
    fn safe_names() {
        assert_eq!(safe_name(r#"a/b\c:d*e?f"g<h>i|j"#), "a_b_c_d_e_f_g_h_i_j");
        assert_eq!(safe_name("你好").len(), 6);
        assert_eq!(safe_name(&"x".repeat(100)).chars().count(), 60);
    }
}