# 纯 Rust 界面方案对比原型

评估去掉 WebView 后，parley 最难的两部分能否用纯 Rust 还原：

1. **来信 HTML 正文**（现在：ammonia 清洗 + sandbox iframe，由 WebView 排版）
2. **富文本写信框**（现在：contenteditable，由 WebView 处理光标、选区和输入法）

各方案渲染同一份输入，与 Chromium（与 Windows 上的 WebView2 同一内核）的截图逐像素对比。
独立 workspace，不参与主程序构建。

**结论：** 选定 Blitz，计划把整个桌面应用迁移到 Dioxus Native。实施计划见 [docs/dioxus-native-migration.md](../docs/dioxus-native-migration.md)（尚未实施）。

## 方案

| 目录 | 方案 | 来信 | 写信框 |
| --- | --- | --- | --- |
| `crates/email-blitz` | A · Blitz（Dioxus Native 的 HTML/CSS 引擎） | `email-blitz` | `composer-blitz`：Rust 文档模型生成 HTML，按应用 `style.css` 排版 |
| `crates/native` | B · Parley 排字 + Vello CPU 绘制，不用 HTML 引擎 | `email-native`：阅读模式 | `composer-native`：自绘 |
| `crates/composer-egui` | D · egui（`egui_software_backend` 截图） | — | TextEdit + LayoutJob |
| `crates/composer-slint` | C · Slint（软件渲染器） | — | TextInput（只支持纯文本） |
| `crates/editor-model` | 共用的写信框文档模型：块、带格式文字段、选区、输入法预编辑、HTML 序列化 | | |
| `crates/prep` | 原样引用 `crates/desktop/src/html.rs` 清洗测试邮件、生成写信框页面 | | |

测试输入在 `corpus/`：6 封邮件（`corpus/email`，图片以 `cid:` 引用 `corpus/assets`），
写信框草稿与两种状态（`corpus/composer`）。

## 结果（`results/scores.json`）

SSIM（8×8 窗口灰度）/ 像素一致率（RGB 差 ≤ 24），基准为 Chromium：

| | Blitz | Parley 自绘 / 阅读模式 | egui | Slint |
| --- | --- | --- | --- | --- |
| 写信框（2 种状态平均） | 0.972 / 97.5% | 0.970 / 97.4% | 0.788 / 91.4% | 0.715 / 87.8% |
| 来信正文（6 封平均） | 0.876 / 94.3% | 0.741 / 87.4%（阅读模式） | — | — |

截图看不出来的发现：

- `dioxus-native-dom 0.8.0-alpha.4` 的 `convert_composition_data` 是 `unimplemented!`，Blitz 也没有 contenteditable，
  输入法只对内置 `<input>`/`<textarea>` 生效。Dioxus Native 里的自定义富文本编辑器目前收不到中文输入法事件，
  需自己接 winit 事件（见下文，已验证可行）。
- Blitz 在来信里的缺口：表格 `border` 属性、`border-collapse` 下单元格边线、行内元素 `padding`、50% 列宽不等、
  缺粗体字形时不合成粗体。
- 截图在 Linux 容器里做：Chromium 会按 fontconfig 把 Calibri/Georgia 换成度量兼容字体，Blitz 不会；
  Chromium 无头模式把输入法候选文字画成黄底，其余方案画下划线。

## 写信框交互测试（选定 Blitz 之后）

`crates/composer-live`：内容、光标、选区、输入法状态在 `editor-model` 的 `Editor` 里，每次变化重新生成编辑区 HTML，
`set_inner_html` 换进 Blitz 文档后增量重排、绘制；点击位置用 Blitz 的命中测试换回模型位置。窗口程序用 winit 自己的事件循环
（Dioxus Native 不转发输入法事件），softbuffer 显示。

结果（`results/composer-live.json`）：

- `editor-model` 单元测试 14 个：输入继承格式、连续输入合并撤销、回车分段 / 退出列表、块首退格先取消列表、跨块选区删除与加粗、
  组字替换选区、中文按字符删除、按词移动 / 删除、图片块。
- 命中往返 351/351：光标放到每个字符边界、取光标矩形再“点击”，都回到同一位置。鼠标拖选、双击选词、工具栏按钮、点中文字右半均正确。
- 同一脚本（`corpus/composer/script.json`）在 Chromium 的 contenteditable 和 Blitz 上逐步截图：12 步块结构全部一致，
  SSIM 0.974–0.991。回车退出列表与 Chromium 一样生成没有段距的 `<div>`（模型里的 `BlockKind::Div`）。
- 每次输入到画完一帧：中位数 2.5–3.2 ms，P90 3.1–4.9 ms（多次运行；672×820，1× 缩放；排版约 1 ms，CPU 多线程绘制约 2 ms）。
  150% / 200% 缩放时绘制随像素数增加。
- 真实窗口（Xvfb + xdotool）：键盘、鼠标、直接输入中文字符、快捷键都走 winit → 编辑模型 → Blitz 的完整路径。
- 真实输入法（ibus 拼音，经 XIM）：`xiazhousan` 依次产生组字事件，编辑框显示带下划线的候选文字，空格上屏“下周三”。
- 过程中发现并绕过的 Blitz / anyrender 坑：`DocumentConfig` 不设 `html_parser_provider` 时 `set_inner_html` 什么也不插入；
  `set_inner_html` 插入的元素不进 `get_element_by_id` 索引；inline-block 在排版文字里占一个 U+FFFC；
  `VelloCpuImageRenderer::render` 不清上一帧命令，不 `reset()` 会越画越慢。
- Windows 实测：微软拼音在 150% 缩放下组字下划线、光标、候选框位置都正确。
- 尚未实测：拼写检查、读屏；未做：滚动、光标闪烁、富文本粘贴、链接编辑对话框。

在 Windows 上试用（Blitz 依赖的 Stylo 在构建时要运行 Python 3：没有 Python 时先 `winget install Python.Python.3.12`，
或把 `PYTHON3` 环境变量设为 python.exe 的完整路径）：

```sh
cargo run -p prep
cargo run --release -p composer-live    # F12 截图到 out/live/，F2 打印当前 HTML，终端打印每次输入的耗时
```

## 重新生成

需要 Rust、Node 和 Playwright 的 Chromium、Python 3（Pillow、NumPy）。在本目录：

```sh
cargo run -p prep                       # 清洗测试邮件，生成 out/docs 和写信框页面
node baseline/chromium.mjs              # Chromium 基准截图
cargo run -p email-blitz --bin email-blitz
cargo run -p email-blitz --bin composer-blitz
cargo run -p native --bin email-native
cargo run -p native --bin composer-native
cargo run -p composer-egui
cargo run -p composer-slint
python3 tools/compare.py                # 打分，写 out/scores.json 和差异图
cargo test -p editor-model             # 编辑操作单元测试
cargo run -p composer-live --bin composer-script   # 写信框脚本测试（Blitz）、命中往返、耗时
node baseline/composer-script.mjs       # 同一脚本在 Chromium 上
python3 tools/compare_script.py         # 逐步对比，写 out/script/compare.json
tools/x11-test.sh                       # 真实 X11 窗口（需 Xvfb、xdotool、ImageMagick）
tools/x11-ime-test.sh                   # 真实输入法（另需 ibus、ibus-libpinyin、dbus-x11）
python3 tools/report.py                 # 生成对照报告 out/report/index.html
```
