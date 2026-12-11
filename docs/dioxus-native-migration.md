# 整个桌面应用迁移到 Dioxus Native：实施计划

*迁移已完成（2026-12-10）：Native 是默认且唯一发布的前端，Windows 安装包和 winget 不再依赖 WebView2。WebView 前端保留为 `--features webview` 构建选项，用于对照和回退，不再发布。全部桌面验收在 Native 下通过。*

## 1. 结论与依据

迁移前，parley 桌面端（`crates/desktop`）使用 Dioxus 0.7 Desktop，通过系统 WebView 渲染 rsx 界面（Windows 是 WebView2，Linux 是 WebKitGTK）。迁移目标是由 **Dioxus Native** 的 Blitz 引擎渲染同一套 rsx 组件，使用 Stylo 算样式、Taffy 排版、Parley 排字、Vello 绘制。

依据是 `prototypes/` 里的对比原型（详见 [prototypes/README.md](../prototypes/README.md)，可视化报告由 `python3 tools/report.py` 生成）：

- **外观：** 用应用原样的 `style.css`，Blitz 画写信框与 Chromium 的 SSIM 0.972；画 6 封真实风格的来信平均 0.876，差距集中在 5 处可修的 CSS 功能（见第 5.3 节）。egui、Slint 都明显更差。
- **写信框交互：** 原型 `prototypes/crates/composer-live` 已能真实打字。同一段操作脚本（打字、拼音组字与上屏、Ctrl+B/I/U、回车、退出列表、退格、按词删除、Shift+↓ 选择、撤销）在 Chromium 和 Blitz 上逐步对比，12 步块结构全部一致，SSIM 0.974–0.991。每次按键到画完一帧中位数约 3 ms（CPU 绘制，1× 缩放）。
- **中文输入法：** Linux 上 ibus 拼音（XIM）与 **Windows 上微软拼音（150% 缩放）均已实测**：组字下划线、光标、候选框位置都正确。

主要风险：Dioxus Native 目前是 **0.8.0-alpha.4**，比应用现用的 Dioxus 0.7 新一个大版本，而且是 alpha。下面的计划把风险最大的部分放在最前面验证，并在切换完成前保留 WebView 版本可随时发布（第 4 节）。

## 2. 目标与范围

**目标：** 发布一个不依赖 WebView 的 Windows 版本，功能与现在的 1.0 一致，CI 的桌面验收测试全部通过。

**不在本次范围：**

- 不改产品功能和界面设计。`docs/PLAN.md` 仍是产品依据；迁移期间看起来、用起来应与现在一致。
- 不改 `mail-core`、`mail-store`、`mail-sync`、`conversation`、`ai` 等非界面 crate，只改 `crates/desktop`。
- macOS 不在 1.0 范围内，不为它额外工作。

## 3. 现在依赖 WebView 的地方

以下由代码清点得到（`crates/desktop/src`，约 19 000 行）。每一项都要有替代方案，第 5 节逐项说明。

| 依赖 | 位置 | 现在怎么做 |
| --- | --- | --- |
| 写信框 | `composer.rs`（8 处 JS）、`selftest.rs`（用 JS 检查隔离与格式命令） | `contenteditable` + `document.execCommand` 做格式；JS 读写内容；粘贴图片由 JS 读剪贴板 |
| 来信正文 | `folders.rs`、`html.rs`、`inline_images.rs` | 清洗后放进空 `sandbox` iframe 的 `srcdoc`，CSP 禁止脚本和其他远程资源；远程图片按“设置 › 通用 › 自动加载外部图片”放行（默认加载） |
| 来信里的链接 | `links.rs` | `<base target="_self">` 让点击变成 iframe 内导航，由 WebView 导航拦截交给 `links::route`；Windows 另接 WebView2 的 `FrameNavigationStarting`（`webview2-com`） |
| 点进来信算选中这封 | `inbox.rs` `FRAME_FOCUS_JS` | iframe 吃掉点击，靠 JS 轮询 `document.activeElement` |
| 已读判定 | `inbox.rs` `BOTTOMS_IN_VIEW_JS` | JS 读卡片位置，判断底部是否滚进可见区 |
| 保持滚动位置 | `inbox.rs` `KEEP_SCROLL_JS` | MutationObserver 在绘制前恢复 `scrollTop` |
| 滚到搜索命中的邮件 | `inbox.rs` | JS `scrollIntoView` |
| 键盘快捷键 | `main.rs` `SHORTCUTS_JS`、`shortcuts.rs` | 全局 `keydown` 监听，转成点击已有按钮（已改为 Rust，见阶段 1） |
| 对话框 | `newmsg.rs` | `<dialog>.showModal()` / `.close()` |
| 聚焦、填值、等待 | `newmsg.rs`、`reply.rs`、`ai_panel.rs` | JS `focus()`、给输入框赋值、`setTimeout` 等待 |
| 窗口与托盘 | `main.rs`、`tray.rs`、`instance.rs` | `dioxus::desktop` 的 `WindowBuilder`、`Config`、关闭时隐藏到托盘、`trayicon` |
| 表单控件 | 多处 | `<select>`（6）、`<input type=date/time>`（各 2）、`<input type=file>`（1）、`<details>`（10）、checkbox/radio/password |
| 样式 | `style.css`（686 行） | grid、`position: fixed/absolute`、`::backdrop`、`:focus-visible`、`:focus-within`、`box-shadow`、`line-clamp`、`@keyframes`、`prefers-color-scheme` 等 |
| 拼写检查、读屏 | — | WebView2 自带 |
| 自动化测试 | `scripts/desktop-*-test.*`、CI | Xvfb + xdotool + AT-SPI（WebKitGTK 提供无障碍树） |

不依赖 WebView、可原样保留的：Windows 通知（`notify.rs`，`tauri-winrt-notification`）、自动更新（`update.rs`）、卸载、单实例的进程部分、所有业务逻辑和 rsx 的组件结构。

## 4. 总体做法

1. **在同一个 crate 里双前端并存，直到切换完成。** 用 Cargo feature 选择前端：`webview`（默认，现在的实现）和 `native`。共用全部组件与业务代码，只有第 3 节列出的点分成两套实现，放在一个薄的平台层里（建议 `src/platform/{webview,native}.rs`），组件只调用平台层。这样任何时候都能从 main 发布 WebView 版本，不会因迁移卡住发版。
2. **去掉所有 `document::eval`。** Native 前端没有 JS。现有 18 处 `document::eval`（另有 `selftest.rs` 自己的 JS 检查） 要么改成 Rust 状态和 rsx 事件（大多数），要么改成对 Blitz 文档的直接调用。先在 WebView 前端里就改成 Rust 写法，两个前端都受益，也缩小平台层。
3. **写信框做成 Blitz 自定义元素。** 文档模型复用 `crates/editor-model`，渲染、命中测试、输入法沿用 `composer-live` 的做法。Dioxus Native 不转发输入法事件，所以写信框要直接接 winit 的 `Ime` 和键盘事件（第 5.2 节）。
4. **来信正文作为子文档显示。** 不再用 iframe：每封来信是一个独立的 Blitz 文档，经应用的 `html.rs` 清洗，由应用自己的网络层加载资源：放行 `data:`，远程图片按现有设置放行，其他一律拒绝。Blitz 不执行脚本，所以没有 JS 沙箱问题；但清洗仍要保留，它还负责去掉表单、嵌入框架和危险链接。
5. **验收以现有测试为准。** 桌面验收测试依赖 AT-SPI；Dioxus Native 通过 AccessKit 提供无障碍树（Linux 上同样走 AT-SPI），尽量让现有脚本不改或少改就能跑 Native 前端。

## 5. 分阶段计划

每个阶段拆成若干可单独推送到 `main` 的小步（按 README“工作约定”：推送前跑 fmt、clippy、全仓测试，推送后确认 CI），任何时候 WebView 版本都可发布。

### 阶段 0：摸底（先做，决定能否按本计划推进）

目的：在投入大量工作前，确认版本升级和几个未验证点的结论。

- 把 `crates/desktop` 升到 Dioxus 0.8（与 Dioxus Native 同版本），WebView 前端在 0.8 下照常工作、CI 全绿。若 0.8 正式版尚未发布，评估锁定 `0.8.0-alpha.x` 的风险，或等待正式版。
- 新建 `native` feature，让应用外壳在 Dioxus Native 下启动并显示主界面（允许功能缺失），记录崩溃和明显错位。
- 逐项确认以下未验证点，结论写回本文第 7 节：
  - `<select>`、`<input type=date/time/file>`、`<dialog>` 模态、`::backdrop` 在 Blitz 中的实际表现（源码显示 checkbox、radio、文本类输入有原生实现，date/time 只有无障碍角色、没有控件）；
  - `dioxus-native-dom` 中尚未实现的事件（`convert_*` 为 `unimplemented!`）：composition、clipboard、toggle、cancel、selection、image、animation、transition、visible。确认应用用到的事件（`onpaste`、`<details>` 的展开）会不会触发这些 `unimplemented!` 而崩溃；
  - 托盘、关闭隐藏到托盘、单实例激活已有窗口：Dioxus Native 是否提供，否则直接用 `tray-icon` 和 winit；
  - 渲染后端：默认 `vello-gpu`（wgpu）。在没有可用 GPU 的 Windows（虚拟机、远程桌面）上能否回落到 CPU（原型用的就是 `vello_cpu`）；
  - 安装包体积、冷启动时间、内存，与 WebView 版本对比；
  - Windows 构建需要 Python 3（Stylo 的构建脚本），CI 和发布流程要装好。

**完成标准：** 一份摸底结论（更新本文第 7 节），以及能在 Windows 上启动的 Native 外壳。若有不可接受的结论（如 GPU 回落不可用、体积过大），在此停下重新决策。

### 阶段 1：去掉 JS（两个前端共用）

在 WebView 前端里就把 JS 换成 Rust，逐个 PR，每个都跑全部验收测试：

| JS | 改成 |
| --- | --- |
| `SHORTCUTS_JS` | 在根组件上处理 `onkeydown`（输入框、写信框、对话框内不触发的规则照搬），直接调用对应的操作函数，不再“点按钮” |
| `KEEP_SCROLL_JS` | 用 `onmounted` 拿到元素后设置滚动位置；Native 下滚动是 Blitz 的节点状态，可同步设置，不存在“先画出顶端再跳”的问题 |
| `BOTTOMS_IN_VIEW_JS` | 用 `onscroll` + 元素位置（`onmounted` 的 `get_client_rect`）在 Rust 里判断 |
| `scrollIntoView`（搜索命中） | `onmounted` 拿到元素后调用 `scroll_to` |
| `FRAME_FOCUS_JS` | 来信改为子文档后（阶段 3），点击事件直接到 Rust，删掉轮询 |
| `newmsg.rs` 的 `showModal`/`close`、`focus` | 对话框改成 rsx 条件渲染的模态层（遮罩 + `aria-modal`）；聚焦用 `onmounted` 的 `set_focus` |
| `reply.rs` 给输入框赋值 | Rust 信号记录输入，恢复或清空草稿时按信号重建收件人控件 |
| `ai_panel.rs` 的 `setTimeout` | `tokio::time::sleep` |
| `composer.rs` 的 8 处 | 阶段 4 整体替换 |

**完成标准：** 除 `composer.rs`、`selftest.rs` 和来信 iframe 相关外，代码里没有 `document::eval`；CI 全绿。

**当前进度。** 草稿删除确认、收件人聚焦和字段更新、搜索结果滚动、AI 面板等待已切到 Rust。

- **快捷键。** 两个前端共用 `shortcuts::mail_action` 和同一组 Rust 操作（搜索、对话和搜索结果导航、写信、回复、转发、邮箱切换），不再点击界面上的按钮。Native 从 winit 窗口事件取按键。WebView 保留一个只转发按键的全局 `keydown` 监听（`platform/webview.rs`）：焦点落在 `body` 上（例如刚点过的按钮已被移除）时，rsx 元素收不到按键；监听还要同步阻止 Ctrl+0 等按键的默认行为。J / K 也在文件夹区的邮件列表中切换（原脚本支持，Native 原先没有），之后由 Rust 把焦点移到选中的一行。Ctrl/⌘+Enter 由回信面板和新邮件面板的 `onkeydown` 处理，两个前端相同。
- **已读判断。** 两个前端都用卡片和时间线的挂载位置（`get_client_rect`）在 Rust 中判断，删掉了 `BOTTOMS_IN_VIEW_JS`。
- **仍用脚本。** WebView 的滚动位置恢复（`KEEP_SCROLL_JS`）保留：`onmounted` 要隔一次往返才滚动，联系人列表重建时会先画出顶端再跳回。来信 iframe 的焦点检测（`FRAME_FOCUS_JS`）随 iframe 一起在切换后删除。
- **验收。** `scripts/desktop-keys-test.py` 在两个前端的 CI 中检查上述快捷键；`desktop-compose-test.py` 用 Ctrl+Enter 发出一封新邮件和一封回信。

**Linux 回归。** WebView 已通过写信、搜索、时间线、联系人列表、附件、账号、发送、链接和 `--selftest`。首次发送验收发现快速输入抄送地址会丢字符。回信改为由 Rust 记录输入，只在恢复或清空草稿时重建收件人控件。修复后，写信、重启恢复草稿与发送均通过复测。全仓 Clippy 通过，`cargo test --workspace` 的 259 项测试通过。

### 阶段 2：Native 外壳与基础界面

**当前进度。** Native 的设置页可以勾选是否加载远程图片。发件地址、发件邮箱、界面语言和写入日历用自绘下拉框（`platform/native_select.rs`）：读屏看到组合框和选项列表，键盘用法与系统下拉框相同，点别处收起。日程表单的日期和时间用自绘控件（`platform/native_date.rs`）：可宽松输入（`2027/1/4`、`930`），离开时改成标准写法，↑↓ 按天或 15 分钟调整，日期旁的按钮（或 Alt+↓）打开月历，方向键选日。`scripts/desktop-calendar-test.py` 在模拟 Outlook 上验收。界面语言切换后立即生效，与 WebView 相同（早先切换时重排整棵界面树的崩溃在当前版本中不再出现，已在 Xvfb 中实测）。

- 窗口：标题、图标、尺寸、最小尺寸、系统缩放（winit `scale_factor`，原型已验证 150%）。
- 托盘与关闭行为（`tray.rs`）、单实例（`instance.rs`）、通知点击后激活窗口。
- 字体：Windows 上英文用系统 UI 字体，中文回落到微软雅黑；确认中文粗体正常（Blitz 不合成伪粗体，微软雅黑自带粗体；开启 `font-embolden` 作为兜底）。
- 深色模式：`prefers-color-scheme` 跟随系统。
- `style.css` 逐页核对：列表、时间线、日历、设置、账号页。对比 WebView 截图，记录不支持的 CSS 并改写（优先改 CSS 写法，其次向 Blitz 上游提交修复）。
- 表单控件：阶段 0 确认不支持的，按“先改用已支持控件，再自绘”的顺序处理。预计需要自绘的有日期、时间选择（`calendar_edit.rs`），下拉框若无弹出层也要自绘。文件选择用 `rfd`（Dioxus Native 的 `file-dialog` 特性即基于它）。

**逐页对照（2026-12-09）。** 在 Linux Xvfb 中用同一个模拟邮箱，分别截取两个前端的对话、回信、新邮件、日历、设置和搜索页面并逐页对照。分栏、导航、按钮、表格和设置表单基本一致。已修正以下差异：

- 搜索框的占位文字补上了 `/` 快捷键提示；
- Native 写信区补上了“在这里写信…”提示，正文下方也有“纯文本预览”，与 WebView 相同；
- 邮件头中发件人、地址和收件人之间的空白已与 WebView 一致。

后来补上的（2026-12-10，改动见 `vendor/README.md`）：

- **省略号。** `text-overflow: ellipsis` 和 `line-clamp` 在 Blitz 中生效，联系人列表、邮件头和搜索摘要的过长文字以“…”结尾；
- **设置页。** Blitz 补上了 `inert`，设置和其他弹窗像 WebView 一样盖在变暗的主界面上，背后的界面不能点击、Tab 也到不了；
- **未加载的图片。** 外部图片被关闭或下载失败时，带替代文字的图片显示为虚线框中的替代文字（WebView 显示破图框和替代文字）；
- **提示与占位文字。** `title` 提示和输入框的 `placeholder` 都能显示；焦点框按 `outline-offset` 画在控件外；未勾选的复选框是灰色边框。

仍有的差异：拼写检查（见第 7 节）。

**完成标准：** Native 版本能完成除写信、看来信正文外的所有操作；各页面与 WebView 截图逐页对照无明显差异。

### 阶段 3：来信正文

**当前进度。** Native 的时间线和文件夹使用独立的 Blitz 子文档显示清洗后的 HTML，支持内嵌资源、来信链接、点击选中邮件及正文高度调整。Linux Xvfb 测试中打开了系统浏览器，点击 `mailto:` 生成了预填的新邮件草稿，并从正文选区复制文字到系统剪贴板。远程图片关闭时零请求，开启时仅加载图片标签引用的图片，始终阻止外链样式表。Native 的 `--selftest` 检查恶意来信清洗，并在窗口中检查了带 CID 图片的新闻信和带边框的表格。

- 子文档：每封来信一个 Blitz 文档，嵌在时间线卡片中，高度随内容；用 `html.rs` 现有的清洗结果（`sanitize_email`、`with_inline_images`）。`wrap_email_document` 里的 CSP 在 Native 下由网络层实现：放行 `data:`；“自动加载外部图片”开启时（默认）放行 `http(s)` 图片，关闭时拒绝；其他远程资源（样式表、字体等）与现在的 CSP 保持一致。原型 `prototypes/crates/email-blitz` 的 `DataUrlOnly` 可作起点。
- 链接：在子文档中处理点击，经 `links::route` 判断后交给系统浏览器或应用内写信（`mailto:`）。删掉 `webview2-com` 相关代码。
- 选择与复制：来信文字可选中、Ctrl+C 复制（Blitz 有文本选区，需接剪贴板）。
- 深色模式下的来信配色（`html.rs` 已有规则，确认在 Blitz 中生效）。
- Blitz 已知缺口（原型中确认）：表格 `border` 属性不画边框；`border-collapse: collapse` 时单元格 `border-bottom` 不画；行内元素 `padding` 不画；两列各 `width="50%"` 时列宽不等；缺粗体字形时不合成粗体。前两项可在清洗阶段把属性改写成内联样式；其余向上游提交修复或接受。

**完成标准：** `samples/` 和原型语料中的来信在 Native 下显示正常；`scripts/desktop-link-test.sh` 通过；关闭“自动加载外部图片”时不发出任何远程请求；`--selftest` 的恶意来信检查改写后通过。

### 阶段 4：写信框

**当前进度。** Native 的写信区使用 `crates/editor-model`，支持粗体、斜体、下划线、列表、键盘和鼠标选区、插入链接、清除格式、撤销重做。剪贴板复制和剪切同时提供 HTML 与纯文本，也可粘贴 HTML、纯文本和图片。恢复旧草稿时按顺序载入内嵌图片，并保留图片格式。Linux 已用实际窗口编辑回复和粘贴图片，并在模拟 Gmail 的“已发送”核对 HTML、纯文本和内嵌 PNG。已在实际窗口用 Ctrl+Enter 发送回复。Native CI 覆盖粘贴、选区复制和剪切、草稿重启恢复和长草稿滚动。Windows 输入法、Word 和截图工具的剪贴板格式已在 Windows 实机验收中检查（第 6 节）。

- 复用 `crates/editor-model` 的文档和编辑操作；`composer-live` 的渲染与命中测试做成 Blitz 自定义元素，放进 rsx 写信区。
- 写信框获得焦点后，通过 Dioxus Native 的 `use_window_event` 接收原始 winit 键盘和 `Ime`（`Preedit`、`Commit`）事件，按原型的方式更新模型。每帧后通过 `Window::request_ime_update` 提交光标矩形。
- 原型尚未实现、正式版必须有的：滚动（含光标跟随）、光标闪烁、复制粘贴纯文本和带格式内容（经 `clean_composer_html` 清洗）、粘贴图片（沿用现在的缩放与 JPEG 压缩规则）、插入链接对话框、清除格式、与现在相同的快捷键、草稿自动保存、回复时引用原文、发送前转换为 HTML 和纯文本（`html_to_text`）。
- 与现有写信框保持一致的行为：回车退出列表生成 `<div>`（原型已对齐）；其余以原型脚本对比的方式逐项核对（`prototypes/corpus/composer/script.json` 可扩充）。
- 拼写检查：WebView2 自带，Native 没有。已决定 Native 版暂不提供，也不接 Windows 的 `ISpellChecker`，见 `docs/PLAN.md` 第 6 节。

**完成标准：** `scripts/desktop-compose-test.py` 在 Native 前端通过；第 6 节 Windows 手工清单中的写信项全部通过。

### 阶段 5：测试、切换与发布

**当前进度。** Native CI 在 Linux 和 Windows 构建，并提供 Windows 手工验收程序和原生窗口截图。在带任务栏的 Windows CI 上，已通过自检、实际窗口绘制、关闭后隐藏、二次启动恢复同一窗口和 `--hidden` 启动验收。Linux 已启用 AccessKit 的 AT-SPI 适配器。Blitz alpha 的无障碍树缺少子文档、坐标和大部分名称，用 `vendor/blitz-dom` 中打了补丁的副本补上（改动见 `vendor/README.md`，升级 Blitz 时先查上游是否已修复）：

- 来信正文和写信区的子文档挂进树中，来信里的链接可以找到并点击；
- 节点带上屏幕坐标；按钮、链接和标题按内容取名，输入框按 `<label>` 取名并提供当前值；
- 带 `disabled` 的控件报告为不可用；
- 焦点在按钮或链接上时，Enter 和空格像浏览器一样触发点击；
- 修正两处会让应用崩溃的上游问题：焦点所在节点不在树中时 AccessKit panic，以及表单控件在同一批 DOM 更新中创建又删除时 panic。

补丁之后，WebView 的整套写信验收 `scripts/desktop-compose-test.py` 不改步骤就能跑 Native 前端。辅助技术发出的操作（读屏的“激活”“聚焦”“滚动到可见处”）经 `vendor/blitz-shell` 转发给 blitz-dom 执行。表单的 `submit` 事件、`required` 校验、密码框、点击时的焦点、子文档滚动和已读判断用的元素位置也已补上。现在全部桌面验收（`.github/workflows/ci.yml` 的 Desktop 任务）都跑 Native 前端。富文本正文能否由读屏连续朗读仍需在 Windows 讲述人中验证。

- 让 `scripts/desktop-*-test.*` 和 `--selftest` 跑 Native 前端：确认 AccessKit 提供的无障碍树（名称、角色）能被现有 AT-SPI 查询找到，必要时补 `aria-label`；`selftest.rs` 改用 Rust 直接驱动写信框模型。
- CI 增加 Native 前端的 Ubuntu 与 Windows 任务，安装 Python 3；稳定后与 WebView 任务并行一段时间。
- 发布：目前只有维护者自己使用，不再单独发预览版，直接切换。`release.yml` 构建 Native 安装包，在 Windows 上安装后运行原生窗口冒烟测试（`scripts/desktop-native-windows-smoke.ps1`），再卸载。安装包和 winget 清单去掉了 WebView2 依赖。`webview` feature 保留一段时间作为回退，CI 仍对它做 Clippy 检查；确认不再需要后删除它、`webview2-com` 依赖和平台层中的 WebView 实现。

**完成标准：** Native 版本成为 winget 默认版本（已完成），WebView 代码已删除（待定）。

## 6. Windows 手工验收清单

每个阶段结束时在 Windows 10 22H2 和 Windows 11 上，各在 100% 和 150% 缩放下检查。维护者已按本清单完成 Windows 实机验收（2026-12-09 确认）；之后的阶段结束时重复检查。

- 微软拼音：组字下划线、候选框贴着光标、空格 / 数字键上屏、Esc 取消、组字中点击别处、退格删组字；
- 写信：打字、选择（鼠标拖选、双击、三击、Shift+方向键）、Ctrl+B/I/U、列表、退出列表、撤销重做、复制粘贴（Word、网页、截图）、发送；
- 来信：表格排版的新闻信、中文通知、带内嵌图片的来信、点链接（浏览器打开）、点 `mailto:`（应用内写信）、“自动加载外部图片”开关；
- 外壳：托盘、关闭隐藏、通知点击、第二次启动激活已有窗口、深色模式、键盘快捷键；
- 读屏：用讲述人（Narrator）读出主要按钮、列表行、写信框内容；
- 性能：冷启动时间、长对话滚动、连续打字不卡（原型基准：每次按键约 3 ms，1× 缩放，CPU 绘制）。

## 7. 风险与未决事项

| 风险 | 影响 | 对策 |
| --- | --- | --- |
| Dioxus Native / Blitz 是 alpha，API 会变 | 升级时返工 | 锁定版本；平台层隔离 Native 相关代码；阶段 0 评估是否等正式版 |
| 尚未实现的事件触发 `unimplemented!` 崩溃 | 运行时崩溃 | 阶段 0 逐个排查应用用到的事件；在上游修复前避开对应写法 |
| 表单控件缺失（日期、时间、下拉） | 需自绘 | 已自绘：`platform/native_select.rs`、`platform/native_date.rs` |
| GPU 不可用时的渲染 | 虚拟机、远程桌面上白屏 | 阶段 0 验证 CPU 回落；必要时默认 CPU 渲染（原型数据显示足够快） |
| 拼写检查消失 | 功能回退 | 已决定 Native 版暂不提供（`docs/PLAN.md` 第 6 节），以后按用户反馈再评估 |
| 自动化测试依赖 WebKitGTK 的无障碍树 | Native 的名称、角色和动作需要重新验收 | Linux 已启用 AccessKit 的 AT-SPI 适配器；Blitz 无障碍树和操作的缺口用 `vendor/` 的补丁补上，全部桌面验收在 Native 下通过 |
| 安装包体积与内存 | 用户可感知 | 阶段 0 测量；Stylo 体积较大，WebView2 是系统组件不计入安装包 |

**阶段 0 摸底记录（2026-12-08）**

下面写“仍需在 Windows 确认”的输入法、托盘和窗口交互，已在第 6 节的 Windows 实机验收中检查。无硬件 GPU 环境下的渲染和 Windows 上的体积、内存对比不在清单内，仍待测量。

- **版本。** crates.io 上的最新 0.8 是 `0.8.0-alpha.4`。两个前端锁定这一版本，默认启用 WebView。Linux 上默认 WebView 已通过编译检查。Native 的 Blitz 依赖声明要求 Rust 1.91，WebView 的新托盘依赖声明要求 Rust 1.90。本次用 Rust 1.100.1 验证。
- **窗口。** Native 直接启动共用的主组件，已在 Linux Xvfb 和 Windows CI 验证。当前预览支持 HTML 阅读和富文本编辑，详细进度见阶段 3 和阶段 4。Native preview 工作流独立构建 Windows 和 Ubuntu 版，运行安全自检并验证实际绘制。现有发布流程继续以 WebView CI 为准。
- **样例界面差异。** 两个前端的主窗口分栏、导航和按钮位置基本一致。Native 截图中搜索框缺少占位文字，联系人名称截断后没有省略号，邮件头中的发件人、地址和收件人之间缺少空白。逐页对照和修正结果见阶段 2。
- **事件与控件。** 源码确认 Blitz 会切换 `<details>` 的 `open` 属性，并通过 `file-dialog` 调用文件选择器。没有找到 `<select>` 的菜单实现或日期、时间选择器。草稿删除使用 Rust 条件渲染遮罩。Clipboard、composition、toggle 等事件转换器仍会 panic，Native 编辑器通过窗口事件和 Blitz 子文档直接处理剪贴板和组字事件。上述控件仍需实机逐项检查。
- **托盘和单实例。** Windows Native 与 WebView 共用托盘菜单和单实例进程逻辑。Native 在托盘创建成功后截获主窗口的 `WM_CLOSE`，隐藏窗口并继续处理托盘事件。已支持按 `--hidden` 启动，托盘初始化失败时主窗口保持可见。Windows CI 已验证关闭隐藏、单实例唤起和后台启动。任务栏菜单与通知点击仍需在安装版中实测。
- **输入法。** Blitz 把 `Preedit` 和 `Commit` 转发给编辑器子文档。Native 编辑器绘制组字下划线，按布局后的光标位置提交候选窗矩形。Windows 仍需确认微软拼音在 100% 和 150% 系统缩放下的实际行为。
- **渲染。** 预览用 `vello-cpu-softbuffer`，Linux Xvfb 已绘制成功。Linux 和 Windows 目标的 Native 构建依赖图均只选用 CPU 后端，未引入 wry、WebKitGTK 或 WebView2。Windows 仍需在无硬件 GPU 的虚拟机或远程桌面中验证。
- **性能与发布。** Linux 下各用同一封样例邮件测量一次，两份调试构建均去掉调试信息。Native 可执行文件为 183 MiB，约 1.0 秒捕获首帧，主进程 RSS 约 80 MiB。WebView 分别为 91 MiB、2.1 秒和 214 MiB。首帧时间含截图开销，RSS 只统计主进程。Windows 安装包体积、冷启动、内存对比，以及 Windows 10/11 的原生窗口与交互验收均待做。

### 本地运行

```sh
cargo run --locked -p letterdesk-desktop -- --email samples/html-newsletter.eml
# 对照 WebView 前端：
cargo run --locked -p letterdesk-desktop --features webview -- --email samples/html-newsletter.eml
```

Native 构建需要 Python 3 和 Rust 1.91 以上。Linux 的依赖列在 CI 的 Desktop 任务中。可用 `xvfb-run -a -s '-screen 0 1600x1000x24' sh scripts/desktop-native-smoke.sh` 测试桌面窗口。CI 的 Windows app 任务上传 `parley-windows-screenshot`，是 Windows 上捕获的样例邮件窗口截图。

## 8. 可直接复用的原型代码

| 原型 | 用途 |
| --- | --- |
| `crates/editor-model` | 写信框文档模型与编辑操作及单元测试 |
| `prototypes/crates/composer-live` | Blitz 渲染编辑区、命中测试、光标矩形、winit 键盘与输入法处理、性能计时 |
| `prototypes/crates/email-blitz` | 只放行 `data:` 的网络层、离屏渲染来信 |
| `prototypes/tools/x11-test.sh`、`x11-ime-test.sh` | 在 Xvfb 中用 xdotool 和 ibus 拼音驱动真实窗口 |
| `prototypes/baseline/*.mjs`、`tools/compare*.py` | 与 Chromium 逐像素、逐步骤对比的方法 |

原型中踩过的坑（实施时注意）：`DocumentConfig` 不设 `html_parser_provider` 时 `set_inner_html` 什么也不插入；`set_inner_html` 插入的元素不进 `get_element_by_id` 索引；inline-block 在排版文字里占一个 U+FFFC；`VelloCpuImageRenderer::render` 不清上一帧命令，每帧要先 `reset()`；inline-block 光标要设 `pointer-events: none`，否则点在光标上会命中光标自身。
