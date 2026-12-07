# 纯 Rust 界面方案对比原型

评估去掉 WebView 后，parley 最难的两部分能否用纯 Rust 还原：

1. **来信 HTML 正文**（现在：ammonia 清洗 + sandbox iframe，由 WebView 排版）
2. **富文本写信框**（现在：contenteditable，由 WebView 处理光标、选区和输入法）

各方案渲染同一份输入，与 Chromium（与 Windows 上的 WebView2 同一内核）的截图逐像素对比。
独立 workspace，不参与主程序构建。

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
  输入法只对内置 `<input>`/`<textarea>` 生效。Dioxus Native 里的自定义富文本编辑器目前收不到中文输入法事件。
- Blitz 在来信里的缺口：表格 `border` 属性、`border-collapse` 下单元格边线、行内元素 `padding`、50% 列宽不等、
  缺粗体字形时不合成粗体。
- 截图在 Linux 容器里做：Chromium 会按 fontconfig 把 Calibri/Georgia 换成度量兼容字体，Blitz 不会；
  Chromium 无头模式把输入法候选文字画成黄底，其余方案画下划线。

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
python3 tools/report.py                 # 生成对照报告 out/report/index.html
```
