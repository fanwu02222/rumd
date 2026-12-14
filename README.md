# rumd

用纯 Rust 写的所见即所得 Markdown 编辑器（界面用 [egui](https://github.com/emilk/egui)），目标是 Typora 那种“点进去就编辑、标记自动隐藏”的体验。

![icon](assets/icon.png)

## 现在能做什么

**编辑**

- 块级所见即所得：标题、段落、引用、列表（含任务列表）、表格、代码块、公式块、分隔线、图片，点进去直接改文字
- 输入 Markdown 标记就地转换（行首 `## `、`- `、`1. `、`> `、``` ``` 等）
- 行内格式：加粗、斜体、行内代码、删除线、链接
- 源码模式（`Ctrl+/`），两种模式共用撤销历史和光标位置
- 粘贴 / 拖入图片，自动复制到文档旁的 `assets/` 目录并插入链接
- 撤销 / 重做，按输入节奏合并成一步

**文件与窗口**

- 多标签页、最近文件、退出时恢复上次打开的标签页
- 打开 / 保存 / 另存为：先写临时文件再改名（写到一半断点也不会损坏原文件）；**只写文件名时自动补 `.md`**
- 文件在磁盘上被别的程序改过：没改过就自动重新加载，改过会问你
- 查找和替换（区分大小写、逐个替换、全部替换）
- 侧边栏在「文件」和「大纲」之间切换：大纲点标题跳转；文件树列出当前文件旁边的文件（或用「打开文件夹」选的目录），
  点一下打开，右键新建文件 / 文件夹、重命名、移到回收站（`Ctrl+Shift+O` 打开文件夹）
- 七套主题配色：浅色、深色、羊皮纸、护眼绿、墨蓝、夜紫、高对比（状态栏或视图菜单切换，记在配置里）
- 导出 HTML（自包含，本地图片内嵌）和 PDF（调用系统自带的 Edge 无头打印）
- 图标：`build.cmd build --release` 构建完成后由 `tools/embed-icon` 把 `assets/rumd.ico` 嵌进 exe（资源管理器、任务栏固定按钮、文件关联都读它）；
  启动时 `src/winicons.rs` 再把图标补到窗口类上，任务栏 / Alt+Tab 也能显示
- 帮助菜单里可把 rumd 登记为 .md 的打开方式（写当前用户注册表，无需管理员；首次使用仍需在资源管理器的“打开方式”里确认一次）
- 设置对话框（`Ctrl+,`）：主题、字号、缩放、粘贴图片的保存目录、文件关联、关于，归在一处
**命令行**

```
rumd [文件…]                              打开编辑器
rumd --export-html <输入.md> <输出.html>   不开窗口，直接导出
rumd --export-pdf  <输入.md> <输出.pdf>
rumd --fresh                              不恢复上次的会话
rumd --screenshot <png> --exit-after 20000  截图后退出（调试用）
```

## 还没做

- 导出模板与打印设置（页边距、页码、纸张大小）
- 表格的行列增删、图片尺寸调整
- 版本信息（文件属性里的产品名、版本号、版权）：`tools/embed-icon` 目前只嵌图标
## 许可证

[Apache-2.0](LICENSE)

## 开发

```powershell
# 编译检查（快）
pwsh -NoProfile -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Temp\opencode\mdtool\chk.ps1"

# 跑单元测试
pwsh -NoProfile -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Temp\opencode\mdtool\tstv.ps1"

# 构建
cargo build --config "$env:LOCALAPPDATA\Temp\opencode\mdtool\devfast.toml"
```

日志和配置：

- 日志：`%LOCALAPPDATA%\rumd\rumd.log`（设置环境变量 `RUMD_LOG=debug` 可看调试细节）
- 设置：`%APPDATA%\rumd\config.json`

## 代码结构

```
src/
  main.rs            入口：命令行参数、命令行导出、窗口与图标
  app/               应用外壳
    mod.rs           标签页、状态、每帧流程、窗口标题、截图自动化
    save.rs          保存与“先保存再关闭”
    pickers.rs       文件对话框、导出、后台任务结果（含 .md 扩展名规则）
    keys.rs          全局快捷键、链接打开（含安全检查）、外部修改检测
    menus.rs         菜单栏
    bars.rs          标签栏、查找栏、状态栏、大纲、正文区域
    dialogs.rs       模态对话框与提示
    tree.rs          侧边栏外壳（文件 / 大纲切换）和文件树的界面
    settings.rs      设置对话框
  document.rs        全文为唯一事实：打开/保存/切分/编辑操作
  block.rs           块解析与渲染（span/content 都是字节范围）
  editor/
    mod.rs           块编辑器：焦点、按键、撤销、粘贴图片
    view.rs          只读块的排版与绘制
    source.rs        源码模式编辑框
  inline.rs          行内 Markdown -> egui 文本
  table.rs           表格解析与排版
  code_highlight.rs  代码着色
  search.rs          查找替换
  images.rs          图片解析与导入
  theme.rs           调色板、字体、egui 样式
  config.rs          设置持久化（含主题预设）
  winicons.rs        任务栏 / Alt+Tab 图标（类图标、AppUserModelID）
  assoc.rs           .md 文件关联（写当前用户注册表）
  filetree.rs        文件树的数据：列目录、新建、改名、移到回收站
  logging.rs         文件日志与 panic 记录
  export.rs          HTML / PDF 导出
assets/              icon.png、rumd.ico 及各尺寸 PNG
tools/
  build-tools.ps1    构建 / 安装下面三个工具到 %LOCALAPPDATA%\rumd\bin（build.cmd 会自动调用）
  dlltool-shim/      dlltool 替代品 + 链接器包装（ld.lld.exe）
  embed-icon/        构建后把图标嵌进 exe，不需要资源编译器
build.cmd            推荐入口：自动准备工具、构建，发布版构建后自动嵌图标
```

几条贯穿全局的约定：

- 正文全文 `String` 是唯一事实，块只是它上面的视图；块用字节范围记录自己在全文里的位置
- 所有字节位置在切片前都要确认落在字符边界上（踩过两次崩溃，见 memory/projects/rumd/lessons.md）
- 帧内可能被修改的数据（块列表、排版缓存）不要跨修改点继续使用
- 文件读写、文件对话框、PDF 打印都放后台线程，界面不阻塞