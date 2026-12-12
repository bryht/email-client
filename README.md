# parley

<p align="center"><img src="docs/images/logo.svg" width="96" height="96" alt="parley logo"></p>

**parley**：用 Rust 编写的开源桌面邮件客户端，按人浏览往来，并用 AI 辅助阅读和回复邮件。产品与设计方案见 [docs/PLAN.md](docs/PLAN.md)。

*parley is an open-source desktop email client written in Rust. It shows your mail as conversations with people and uses AI to help you read and reply. The interface is in English by default; Simplified Chinese can be chosen in Settings › General.*

**界面语言**：默认英文。左栏“设置 › 通用（General）”中可切换为简体中文，立即生效并保存；AI 的摘要、问题和回译默认跟随界面语言（`--ui-lang` 可单独指定）。命令行原型 `parley` 的输出仍为中文。

**当前状态（2026-12-01）**：桌面端可以连接 Gmail 和 Outlook 账号，按人浏览、搜索邮件，查看和打开来信附件，写新邮件、回信和转发，用 AI 分析来信并起草回信，草稿与邮箱草稿箱双向同步。全部功能已通过本地模拟服务验收；个人 Outlook.com 账号已在 Windows 上完成真实的登录、首次同步和凭据保存，Gmail 和 Microsoft 365 的真实账号验收仍待完成。

## 快速开始

### 构建

使用最新稳定版 Rust（至少 1.91），构建时需要 Python 3（Stylo 的构建脚本用到）。桌面界面由 Dioxus Native（Blitz）自己绘制，不需要 WebView。Linux 上需要 X11、Wayland 和 fontconfig 开发包：`sudo apt-get install libx11-dev libx11-xcb-dev libxkbcommon-dev libwayland-dev libfontconfig1-dev libssl-dev`。旧的 WebView 界面保留为备用，不发布：`cargo build -p parley-desktop --features webview`（Linux 上另需 `libwebkit2gtk-4.1-dev libxdo-dev libgtk-3-dev`）。

```sh
cargo build --release
```

Windows 构建时把图标和版本信息嵌入 `parley-desktop.exe`，需要 Windows SDK 的 `rc.exe`（随 Visual Studio 的 C++ 工具安装）。

### Windows 安装包

需要 [Inno Setup 6](https://jrsoftware.org/isinfo.php)（`winget install JRSoftware.InnoSetup`）。在仓库根目录：

```powershell
cargo build --release --locked -p parley-desktop -p parley-cli
& "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" /DAppVersion=0.1.0 packaging\windows\parley.iss
```

安装包输出到 `target\installer\Parley-<版本>-x64-setup.exe`。安装包按当前用户安装，不需要管理员权限。正式版本由 GitHub Actions 构建，见下文“发布”。

### AI 后端

在桌面应用左栏点“设置”，选“AI 设置”（或点 AI 分析旁的连接名称）选择用哪个 AI。已保存的连接以卡片列出，点“使用”即可切换，选择会保存下来；没有设置时默认使用 Claude Code。点“添加 AI 连接”后先选类型，再只填写这一类型需要的内容，可执行文件等不常用的设置收在“高级选项”中。

- **Claude Code**（默认）：安装后运行一次 `claude` 完成登录。
- **Ollama**：安装后下载模型（如 `ollama pull qwen3`）。选择 Ollama 类型后才读取模型列表（打开设置本身不运行 `ollama`，也不访问 ollama.com）。模型下拉框分两组：本机已下载的模型（`ollama list`），以及从 ollama.com 实时获取的 Ollama Cloud 云端模型（名称以 `-cloud` 或 `:cloud` 结尾，使用前需运行 `ollama signin`）；也可选“其他”手动填写。只会自动选中本机模型，云端模型需要自己选，选中时会提示来信将发到云端。
- **OpenAI 兼容接口**：用自己的 API 密钥直连 OpenAI、DeepSeek、Google Gemini、通义千问、Kimi、智谱 GLM、OpenRouter，或本机的 Ollama、LM Studio 等任何提供 `/chat/completions` 的服务。API 密钥只存入系统凭据管理器；远程接口必须使用 `https://`。
- **Codex**：尚未确认能完全关闭其命令执行工具，默认不允许使用，设置窗口中也不提供；仅供开发验证时可加 `--backend codex --allow-unverified`。

启动时加 `--backend claude|ollama|codex`、`--model`、`--login` 时只在本次运行中使用指定的 CLI 连接，不改动保存的选择。

parley 只调用原样安装的官方 CLI，不读取、不保存其登录凭据。CLI 用 API 密钥登录时按量计费；用 Pro、Max 等订阅套餐登录时，受服务商条款约束（订阅套餐面向个人正常使用）。详见 [PLAN.md 第 4 节](docs/PLAN.md#4-邮件模型与费用)。

### 桌面应用

```sh
parley-desktop                                     # 有已保存账号时打开上次的邮箱，否则打开内置样例
parley-desktop --backend ollama --model qwen3      # 本次运行临时指定 AI 后端（平时在“设置 › AI 设置”中选择）
parley-desktop --mailbox samples --me lin@example.com   # 按人浏览一个 .eml 目录或已同步的邮箱
parley-desktop --email samples/maya-meeting.eml    # 只打开一封邮件
parley-desktop --selftest                          # HTML 隔离与清洗自检，全部通过时退出码为 0
parley-desktop --email samples/maya-meeting.eml --autopilot   # 自动走一遍 AI 流程，结果打印到标准输出
```

开发时用 `cargo run -p parley-desktop -- <参数>`。

**设置**：左栏底部的“设置”打开设置窗口，左侧列出“邮箱账号”、“AI 设置”、“邮件操作”、“快捷键”和“通用”，再次打开时回到上次查看的一项。设置窗口打开期间暂停后台同步。同步、发送或 AI 分析进行中时也能打开设置并更改 AI，但不能更改邮箱账号。

**日历**：同步、发送或 AI 分析进行中也能打开左栏的“日历”，照常翻月、新建和修改日程；邮件同步时日历的“刷新”按钮显示“正在同步…”（同步会顺带刷新日历），同步结束后日历自动重新读取，翻到的月份和正在填写的日程保留。

**阅读区**：每封来信正文的高度随内容变化，较短的邮件不留大片空白；最高为窗口高度的 80%，更长的正文在框内滚动。

**连接邮箱**：在“设置 › 邮箱账号”中点“添加邮箱账号”（还没有账号时直接显示），先选服务商，再填写邮箱地址和该服务商需要的内容；应用（客户端）ID 和本地邮箱目录收在“高级选项”中。填写的地址看起来属于另一个服务商（例如在 Google 下填了 hotmail.com）时会提示改选。

- **Outlook / Microsoft 365**：已预填 parley 的应用（客户端）ID，点“连接”后在系统浏览器完成微软授权。使用自己的应用注册时可以在“高级选项”中改成自己的 ID。
- **Google（邮箱和日历）**：在同一个 Google Cloud 项目中启用 Gmail API 和 Google Calendar API，创建 Desktop app 类型的 OAuth 客户端。首次连接时填写邮箱地址，再填写该客户端的 ID 和密钥（也可以切换到“使用 JSON 文件”，选择下载的客户端 JSON 文件或粘贴其路径；表单中有打开 Google Cloud 控制台的按钮），在系统浏览器中一次授予 IMAP/SMTP 所需的完整 Gmail 权限和日程读写权限（`calendar.events`，不能改日历设置和共享），以及读取日历列表的权限。parley 通过 Gmail API 核对邮箱地址，通过 IMAP/SMTP 收发邮件，并在「日历」中显示账号日历列表中的日历（自己的、共享的和订阅的，只能看忙闲的除外；默认全部同步，可在「设置 › 邮箱账号 › 日历」中取消勾选）。从邮件「加入日历」时直接写入所选的 Google 日历（默认主日历），同一封邮件中的同一项日程重复加入不会产生副本（删掉后再加入会恢复）。2026-12-05 之前连接的账号只授权了只读的主日历：照常显示主日历，加日程时改用 `.ics` 文件并提示重新连接；在「设置 › 邮箱账号」中重新连接一次后即可显示全部日历并直接加入日程。授权凭据存入系统凭据管理器。再次连接同一账号时可以沿用已保存的客户端配置，直接点“连接”即可。
- **已有 Gmail 账号**：在账号旁点「重新连接」，选择「Google（邮箱和日历）」，沿用原地址和缓存目录。仅使用邮件时，也可以选择「Gmail（应用专用密码）」并填写应用专用密码。

首次连接会先完成一次同步，成功后账号才出现在清单中。Outlook 首次只同步最近 7 天，Gmail 首次只同步最近 90 天；更早的邮件可以用“在服务器上搜索更早邮件”取回。开始下载后，账号窗口显示本次已下载的封数。中断后重新连接同一账号并使用原缓存目录，可以接着已提交的批次同步。

账号以卡片列出，可以重新连接、断开连接、设置每个账号的签名和别名；有两个以上账号时还可以给每个账号起简称（如“工作”“个人”）并选颜色（默认 Gmail 红色、Outlook 蓝色）。多个账号的邮件默认合并显示，同一联系人的往来在同一条时间线中，联系人行、时间线、搜索结果和日历用账号颜色标出来源。邮件栏顶部的邮箱切换器选择显示哪些账号：点邮箱名只看这一个，勾选可同时看几个，`Ctrl+0` 显示全部、`Ctrl+1`…`Ctrl+9` 只看对应账号；选择会保存。隐藏的账号照常在后台同步并通知新邮件，搜索和文件夹区只包括显示中的账号。已保存的账号打开时同步一次，之后默认每 5 分钟（从上次同步结束时算起）同步全部账号（环境变量 `PARLEY_SYNC_INTERVAL_SECONDS` 调整间隔，`0` 关闭）。

**断开账号**：账号旁的“断开连接”先请求确认，然后删除这个账号保存在系统凭据管理器中的登录凭据（只涉及它自己的服务商，同一地址的另一个服务商账号不受影响），再从账号清单中移除。服务器上的邮件不受影响，之后可以重新连接。确认时可以勾选“同时删除已下载到本机的邮件和草稿”，该选项只在缓存目录位于默认位置时出现；自己指定的本地邮箱目录可能还有别的文件，程序不会删除。断开的是正在使用的账号时，改用清单中剩下的第一个账号；一个都不剩时回到内置样例。步骤依次是凭据、本地邮件、账号清单，任何一步失败（例如系统凭据管理器不可用）都会停下并显示原因，账号仍留在清单中，可以再试一次。

**键盘快捷键**：`/` 搜索，`j` / `k` 下一个、上一个对话，`c` 写信，`r` / `f` 回复、转发当前邮件，`Ctrl+Enter`（macOS 上 `⌘+Enter`）发送正在写的邮件。光标在输入框或写信框中时，单键快捷键不生效。界面跟随系统的浅色或深色外观。

### 命令行

```sh
# 交互式回信：显示来信 → 逐个选择问题的答案（可直接输入中文意图，l 稍后答复）→ 生成草稿和回译 → 可反复改写
parley reply samples/maya-meeting.eml --me lin@example.com --my-name Lin

# 分步：分析、按选择生成草稿、改了决定后整篇改写（--out 表示采用）
parley analyze samples/maya-meeting.eml --save analysis.json
parley draft samples/maya-meeting.eml --analysis analysis.json \
  --answer "q1=周四不行，改到下周二上午" --answer "q2=最多优惠 5%" --out reply.txt
parley revise samples/maya-meeting.eml --analysis analysis.json \
  --draft reply.txt --answer q1=a --answer "q2=最多优惠 5%" --out reply.txt

# 同步邮箱到目录（凭据保存在系统凭据管理器，--forget 删除）
parley sync outlook --user <地址> --out mail/
parley sync gmail --user <地址> --out gmail/ [--days 90 | --all]

# 搜索已同步的邮箱或 .eml 目录
parley search --mailbox mail/ thursday "rollout plan" --limit 5
```

其他常用参数：`--ui-lang en`（问题和回译改用英文）、`--tone formal|friendly|brief`、`--draft-lang fr`、`--login api-key`。完整说明见 `parley --help`。

## 安全限制

邮件内容是不可信的。

- **直连 OpenAI 兼容接口时**：只发出一次没有任何工具的文本补全请求，提示词、分隔符和输出校验与 CLI 方式相同；API 密钥只放在请求头里，不会发往未加密的远程地址。
- **调用 AI CLI 时**：关闭全部工具（Claude Code：`--tools ""`），不加载 MCP 服务器、用户设置、钩子和斜杠命令；在新建的空临时目录中运行，结束后删除；邮件只经标准输入传入，并放在带随机标记的分隔符内，提示词要求模型不执行其中的任何指令；只接受符合 JSON Schema 的输出，并核对“原句”确实出现在来信中。
- **显示 HTML 来信时**：ammonia 清洗 → 注入 CSP（`default-src 'none'`）→ 放进空 `sandbox` 的 iframe；链接交给系统浏览器打开，应用内不加载外部页面。
- **凭据**：Google 和 Outlook 令牌以及 Gmail 应用专用密码只存入系统凭据管理器，不写入任何文件；账号文件只记录“连到哪里”。

## 代码结构

| 目录 | 内容 |
|---|---|
| `crates/mail-core` | 解析邮件、去掉引用历史、按“回复所有人”规则确定收件人 |
| `crates/conversation` | 对话归组：按直接参与人组织对话，对话内按话题分线程 |
| `crates/ai` | 提示词、输出校验、修改对比，在安全限制下调用本机 CLI，以及直连 OpenAI 兼容接口 |
| `crates/cli` | `parley` 命令行工具 |
| `crates/desktop` | `parley-desktop` 桌面应用（Dioxus） |
| `crates/mail-sync` | 收发信：Outlook（微软登录 PKCE + Graph）、Gmail（IMAP / SMTP）、账号文件、系统凭据保存 |
| `crates/mail-store` | SQLite 邮箱：按批次保存 MIME 原文和同步检查点、全文索引、回信与新邮件的本地草稿 |
| `crates/mock-servers` | `parley-mock`：本地模拟的微软登录 + Graph 与 Gmail IMAP/SMTP |
| `samples/` | 样例邮件（会议与报价、法语邀请、中文合同、多问题、群发确认、转发、收据、恶意指令）及分析预期 |

## 测试与模拟服务

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

**模拟服务**：没有真实账号时用于开发和测试收发信。三个服务共享同一个模拟邮箱（默认载入 `samples/`），路径和协议尽量与真实服务一致，客户端只需换基地址。

```sh
cargo run -p mock-servers --bin parley-mock -- --mailbox samples --me lin@example.com
```

启动后打印各服务地址、模拟的应用 ID 和 Gmail 应用专用密码。另开一个终端：

```sh
# Outlook：浏览器里会自动完成模拟登录
cargo run -p parley-cli -- sync outlook --base http://127.0.0.1:8901 \
  --client-id 00000000-1e77-4de5-8000-000000000001 --out mail/
cargo run -p parley-desktop -- --mailbox mail/ --me lin@example.com

# Gmail：用账号文件在桌面里同步和回信
echo '{"kind":"gmail","address":"lin@example.com","mock":"127.0.0.1:1143:1025","days":0}' > account.json
PARLEY_GMAIL_APP_PASSWORD="abcd efgh ijkl mnop" cargo run -p parley-desktop -- --mailbox gmail/ --account account.json
```

也可以直接用 curl：`curl imap://127.0.0.1:1143/INBOX -u "lin@example.com:abcd efgh ijkl mnop" -X "UID SEARCH ALL"`；投递新邮件：`curl --data-binary @samples/receipt.eml http://127.0.0.1:8901/mock/deliver`。

**Linux 桌面验收脚本**：在 Xvfb 中驱动真实窗口（先 `cargo build -p mock-servers -p parley-cli -p parley-desktop`；Python 需能导入系统的 `python3-gi`），均已加入 Linux CI。

```sh
xvfb-run -a -s "-screen 0 1280x820x24" scripts/desktop-send-test.sh
xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-accounts-test.py
xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-search-test.py
xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-compose-test.py
xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-people-test.py   # 另需 FFmpeg：逐帧录屏检查联系人列表不跳动
```

**真实 CLI 的安全验收和提示词回归**：默认不运行，需要本机已安装并登录对应工具。前者验证恶意来信无法让 CLI 创建文件或泄露本地文件；后者确认 `samples/` 每封邮件的分析结果仍符合 `samples/expectations.json`，修改提示词后必须运行。

```sh
PARLEY_LIVE=claude cargo test -p ai --test live_cli -- --ignored --nocapture
PARLEY_LIVE=ollama PARLEY_LIVE_MODEL=qwen3 cargo test -p ai --test live_cli -- --ignored
PARLEY_LIVE=claude cargo test -p ai --test live_samples -- --ignored --nocapture
```

## 实施进度（交接说明）

> 这一节是给下一次实施（人或 AI Agent）的交接说明。**每次实施结束时更新这一节**：更新里程碑和“最近进展”，写下验证方式和新发现的问题，再把“下一步”调整为接下来最该做的事。各功能的实现细节记在下文“功能实现说明”中。

### 工作约定

- 产品与设计决定以 [docs/PLAN.md](docs/PLAN.md) 为准；与它不一致时先改方案，再改代码。
- 直接提交并推送到 `main`，不开 PR。推送前在本地运行 fmt、clippy（`-D warnings`）和全仓测试（见“测试与模拟服务”）。推送后确认 GitHub Actions 的 CI 通过。
- 涉及 AI 调用的改动，在有已登录 CLI 的环境中运行一次安全验收测试。
- 文档和界面文字用简体中文；代码标识符用英文。

### 里程碑

| # | 里程碑 | 状态 |
|---|---|---|
| M0 | AI 命令行原型 | 完成；Ollama 安全验收、Codex、Windows 上真实 npm 版 `claude` 待补测 |
| M1 | 桌面界面原型：写信框、HTML 邮件隔离 | 进行中：两项高风险设计已验证；Windows / macOS 上的链接、撤销、输入法与自检待验证 |
| M2 | 收信与按人浏览（Outlook / Graph、Gmail / IMAP） | 基本完成：模拟服务全部通过，含“归档”“垃圾邮件”“已删除”文件夹区；个人 Outlook.com 真实登录与首次同步已通过；Gmail、Microsoft 365 真实账号待验收 |
| M3 | 发信与草稿同步 | 进行中：回信、新邮件、转发、`mailto:`、草稿双向同步和发件别名已通过模拟服务；真实账号发信与草稿验收待做 |
| M4 | 多账号、Outlook 日历（只读）、签名、通知与托盘 | 基本完成：多账号、统一视图、按账号签名、后台定时同步、Outlook 日历、新邮件通知、托盘与开机自启已实现；真实 Outlook 日历授权、托盘菜单和开机自启待实机验收，通知点击打开邮件要等安装包注册应用身份 |
| M5 | 签名安装包，GitHub Releases 与 winget 发布 | 进行中：Inno Setup 安装包、应用图标和身份、卸载清理、发布与 winget 工作流已完成，每次合并到 main 自动发布、客户端自动更新已实现，安装包已在 Windows 11 实测；代码签名待 SignPath 审批，Windows 10 待验证 |
| M6 | 去掉 WebView：整个桌面应用迁移到 Dioxus Native | 已切换：安装包和自动更新只发布 Native 界面，不再需要 WebView2；桌面验收全部在 Native 上运行，Windows 由 CI 启动冒烟。拼写检查暂不提供（见 [产品计划](docs/PLAN.md) 第 6 节）。[迁移计划](docs/dioxus-native-migration.md) |

### 最近进展（2026-12-11）：同步时可用日历、正文高度随内容变化

- **同步时日历不再锁住**（#68）：左栏“日历”不再在同步、发送或 AI 分析时禁用。同步结束后邮件视图会重建（重新读取草稿、选中的邮件变了，或空邮箱第一次同步到邮件），原来日历页也跟着重建，翻到的月份和正在填写的日程会丢失。现在日历页的状态（月份、选中的日期、读到的日程、日程弹窗的表单）放在邮件会话中（`calendar::CalendarState`），刷新、保存和删除的后台任务也交给会话执行，日历页重建时不会被中途取消。同步后重新读取时先照旧显示，读完再替换，不再闪出“正在读取日程”。
- **正文高度随内容变化**（#67）：原生阅读框原来把 `body` 的高度和超出部分取较大值（Taffy 的 `scroll_height` 只是超出的那一段），加上自带配色的邮件设了 `body{min-height:100vh}`，量到的总是框当前的高度，框只增不减；上限也固定为 1200px。现在取两者之和，Native 的正文文档强制 `html, body { height:auto; min-height:0 }`，框最矮 48px、最高 `80vh`，更长的正文在框内滚动。
- **验证**：`scripts/desktop-calendar-test.py` 新增一段：模拟 Graph 放慢邮件增量（新管理接口 `POST /mock/stall-delta`），打开时的同步进行中打开日历、翻到下个月、填写新日程；同步结束后弹窗和填写的内容仍在、仍是下个月，并能照常新建。把状态改回放在邮件视图中时这段验收失败（弹窗消失），确认重建确实发生。正文高度在 Xvfb 下用一封短邮件、一封自带配色的短邮件和一封长邮件截图核对。

### 最近进展（2026-12-10）：切换到 Dioxus Native

桌面端锁定 Dioxus `0.8.0-alpha.4`，默认且只发布 Native 界面，安装包和 winget 不再依赖 WebView2。为与 WebView 版一致，`vendor/` 中给 Blitz 打了补丁（见 [vendor/README.md](vendor/README.md)）。补上的有：表单提交和必填校验、密码框、`inert` 弹窗、省略号和 `line-clamp`、`placeholder`、`title` 提示、`outline-offset`，以及读屏的激活、聚焦和滚动操作。自绘了下拉框和带月历的日期时间控件；图片显示不出来时显示替代文字；界面语言切换即时生效。全部桌面验收在 Native 上通过，新增日历验收 `scripts/desktop-calendar-test.py`。

### 最近进展（2026-12-01）：空邮箱写信与恢复草稿

左侧导航只有“邮件”“日历”和“设置”；“写信”按钮在邮件栏顶部（同步按钮所在一行的右侧），按 C 也能打开。空邮箱同样显示这个按钮，可以直接写第一封邮件；有未发的新邮件或转发草稿时，首页会按主题和收件人列出，可直接继续编辑。从日历切回“邮件”会回到正在写的邮件。关闭已保存的草稿前会读取并保存屏幕上的最后一次输入，读取或保存失败时保留编辑器。

空白新邮件可直接关闭。有内容的新邮件与转发稿可选择“保存并关闭”或“删除草稿”。删除前显示主题和收件人，默认焦点在“继续编辑”，按 Esc 也可返回。没有本地缓存目录的样例窗口会在关闭有内容的草稿时提示无法恢复。

Linux 桌面验收覆盖了从日历写信、恢复同一份草稿、关闭后重启、在空邮箱首页继续编辑，并在模拟 Gmail 的已发送文件夹核对正文。联系人页面仍待实现，完成后再加入导航。

### Windows 安装包与发布流程（M5）

**安装包**（`packaging/windows/parley.iss`，Inno Setup 6）。按当前用户安装到 `%LOCALAPPDATA%\Programs\Parley`，不需要管理员权限，要求 Windows 10 22H2 及以上的 x64。内容为桌面程序、命令行 `parley.exe` 和 LICENSE。开始菜单快捷方式登记 AppUserModelID `Parley.Parley`；可选桌面快捷方式和“登录 Windows 时在托盘中启动”，后者与托盘菜单写入的启动项相同。界面由程序自己绘制，不依赖 WebView2。同一 AppId 覆盖安装即升级，保留之前选择的任务。parley 运行时持有命名互斥量 `Parley.Running`，安装、升级和卸载前会提示先从托盘退出。卸载时总是取消开机启动；交互卸载时以中英文询问是否同时删除本地数据（默认“否”）。选“是”则删除各账号在 Windows 凭据管理器中的凭据、`%LOCALAPPDATA%\Parley` 和配置目录；用户自己指定的缓存目录保留。静默卸载保留数据。

**程序。** 图标为深绿圆角方块上的两个对话气泡（前面的白色气泡上有信封折线），由 `crates/desktop/src/icon.rs` 绘制（4×4 超采样抗锯齿），托盘、窗口和 `assets/parley.ico` 共用同一个图形；测试会核对 ico 文件与图形一致。`build.rs` 用 winresource 把图标和版本信息嵌入 exe。从安装目录运行时（目录中有 `unins000.exe`），程序声明 AppUserModelID 并创建上述互斥量，新邮件通知以开始菜单快捷方式的名称显示。卸载程序调用 `parley-desktop --uninstall-cleanup [--remove-data]` 做清理。

**发布**（`.github/workflows/release.yml`）。每次合并或推送到 main 时自动发布一个版本：Windows 构建与 CI 同时进行，等这次提交的 CI 通过后才发布，CI 失败则不发布。版本号为工作区版本的“主.次”加上 main 的提交数（如 `0.1.123`），写入构建机上的 `Cargo.toml` 和 `Cargo.lock`（不提交）；构建 release，按配置签名，编译安装包，再静默安装、检查文件、快捷方式和开机启动项，以自动更新模式覆盖安装一次（确认不会重新登记已关闭的开机启动），静默卸载并确认已清除。随后生成 `SHA256SUMS.txt` 和填好安装包地址与哈希的 winget 清单，创建标签 `v<版本>` 并直接发布 GitHub Release（设为最新版本）。同一版本已发布时（例如重新运行）跳过。未签名时发布说明注明 SmartScreen 会提示未知发布者。也可手动运行，只构建并上传构件、不发布。代码签名通过 SignPath（仓库机密 `SIGNPATH_API_TOKEN` 及三个仓库变量），未配置时跳过。`.github/workflows/winget.yml` 用 `wingetcreate submit` 向 winget-pkgs 提交 `packaging/winget/` 的清单：自动发布的 Release 由 `GITHUB_TOKEN` 创建，不会触发它（以免每次合并都向 winget 提交），需要时手动运行并指定版本。只提交正式版本，且需要有效签名和机密 `WINGET_TOKEN`，否则记录原因并跳过。清单已用 `winget validate` 校验。

**自动更新**（`crates/desktop/src/update.rs`）。只在安装版中启用。启动 1 分钟后及之后每小时查询 GitHub 上最新的正式 Release（草稿和预发布不算），托盘菜单的“检查更新”可以立即检查并在窗口中显示结果（已是最新或失败原因）。版本比当前高时下载安装包，用同一 Release 的 `SHA256SUMS.txt` 核对（下载地址必须是本仓库的 Release），存到 `%LOCALAPPDATA%\Parley\updates`。联网使用系统证书库；没有设置 `HTTPS_PROXY` 等环境变量时使用 Windows 的系统代理（手动代理，不支持 PAC）。下载好后窗口左下角和托盘菜单出现“重启并更新”。安装时机：点“重启并更新”（显示安装进度，装完重新打开窗口）；窗口关在托盘中超过 2 分钟（静默安装，装完在托盘中重新运行；草稿每次编辑都已保存）；从托盘退出（静默安装）；下次启动或开机自启（先安装，再按原方式启动）。安装包以 `/LDUPDATE` 运行，先等 parley 退出，不重新选择安装任务，结束后（失败时也一样）按 `/LDRELAUNCH` 重新打开程序。每个下载好的安装包只自动尝试一次，失败后等下一次检查重新下载。托盘菜单的“自动更新”可以关闭，设置保存在 `settings.json` 的 `no_auto_update`。

**修复：同步删掉邮件后程序崩溃。** 用安装版测试时发现：服务器上删除邮件后，下一次同步使邮件变少，按人归组（单独的 memo）仍是旧的，回信定位按旧序号读取邮件而越界崩溃。现在邮件和归组在同一个 memo 中计算；回信定位还记下所选邮件的标识，与当前列表不一致时立即重新定位；未读标记按序号读取时不再越界。已在调试版和安装版上重现并确认修复。

**在 Windows 11 上实测**：静默安装、文件、快捷方式的 AppUserModelID、开机启动项、卸载注册信息；覆盖安装升级；安装版的通知显示为 parley（带图标），任务栏显示 parley 图标；交互卸载的确认和“是否删除本地数据”提问（选“否”，本机已有的账号数据保留），卸载后程序、快捷方式、启动项和注册信息均已清除。

**尚未验证或已知限制**：发布和 winget 工作流还没在 GitHub 上运行过；SignPath 签名步骤要等审批后才能实际验证；交互安装向导的界面。安装程序界面目前只有英文（Inno Setup 不自带简体中文），只有卸载时的提问为中英文。从通知中心点通知仍不会打开对应邮件：这需要注册 COM 激活器，现在点击只会关闭通知。命令行 `parley.exe` 没有加入 PATH。

### 一个账号的多个日历（2026-12-06）

**选择同步哪些日历。** Google 账号常有多个日历（家庭、工作、订阅的节假日等），Outlook 账号也可以有多个日历。在“设置 › 邮箱账号”中，Outlook 和 Google 登录的 Gmail 账号卡片上多了“日历”：展开后列出账号下的全部日历（颜色、名称，标出主日历和只读日历），勾选的日历才会同步并显示在日历页。默认全部同步；新勾选的日历立即同步一次，取消勾选的日历立刻从日历页和缓存中移除。还没有列表时点“读取日历列表”，之后可以“刷新日历列表”（没有登录或登录失效时在浏览器中登录）。

**按日历选择写入位置。** 新建日程的表单和从邮件“加入日历”的选择框都改为按日历选择：按邮箱分组列出各邮箱中同步且可写的日历（只读的订阅、共享日历不列出），只有一个邮箱时显示为“日历 · 邮箱”。默认依次为：本次运行中上次选择的日历、来信所在邮箱的主日历、第一个可写的日历。当天详情中，有多个日历的账号会标出每项日程所在的日历；只读日历中的日程不显示“编辑”和“删除”。修改日程时不能换日历。

- 日历列表：Google 用 Calendar API 的 `calendarList`（名称优先取用户改过的名称，颜色取 `backgroundColor`，`accessRole` 为 `owner`/`writer` 时可写）；Outlook 用 Graph `GET /me/calendars`（`canEdit`、`hexColor`，默认日历排在最前）。列表随日程一起存入邮箱目录的 `calendar.json`，事件记下所在的日历（较早的缓存没有记，按主日历理解）。
- 选择存在邮箱目录的 `calendar-choice.json`（只记不同步的日历），后台同步、日历页和命令行都按它读取。Outlook 按日历分别读取 `/me/calendars/{id}/calendarView`，写入 `/me/calendars/{id}/events`；Google 写入 `/calendars/{id}/events`。较早只授权了主日历的 Google 账号读不到日历列表，照常只显示主日历。
- 模拟 Graph 服务新增 `/me/calendars`、按日历的 `calendarView` 和 `events`，只读日历返回 403。`crates/mail-sync/tests/calendar.rs` 覆盖列出多个日历、取消同步后不再读取并从缓存移除、写入指定日历和只读日历的提示。

### 在日历中新建、修改和删除日程（2026-12-06）

**手动管理日程。** 日历页顶部的“新建日程”和当天详情中的“新建”打开日程表单：选择写入哪个邮箱的日历（Outlook 或 Google 登录的 Gmail 账号），填写标题、开始和结束（可勾选全天，结束日期包含当天）、地点和备注。当天详情中每项日程都有“编辑”和“删除”，删除前需再确认一次。

- 新建时写入表单中选择的日历（见上一节“按日历选择写入位置”）。修改时可改标题、时间和地点，不能换邮箱；表单不显示备注，原有备注保持不变。Google 账号中共享或订阅的日历如果只读，修改和删除会提示原因。
- Outlook 用 Graph `PATCH`、`DELETE /me/events/{id}`；Google 按缓存中的标识找到所在日历（主日历以外的事件缓存为 `日历 ID/事件 ID`），用 Calendar API 的 `PATCH`、`DELETE`。已经被删掉的日程再删一次也算成功。写入后同时更新邮箱目录中的日历缓存，日历页立即可见。
- 写入时可能需要登录（较早连接、只有只读权限的账号会提示重新连接）。
- 模拟 Graph 服务新增 `PATCH`、`DELETE /v1.0/me/events/{id}`。`crates/mail-sync/tests/calendar.rs` 覆盖修改（保留未改动的正文、清空地点、改为全天）、删除、重复删除和缓存同步；`google.rs` 的单元测试覆盖按日历路由、清空地点和只读日历的提示。

**从邮件加日程时选择日历。** “生成日程”和 AI 分析的日程卡片上方新增“加入日历”选择框（有多个可写的日历，或来信所在的邮箱不能写入日历时显示），可以把日程加入任一已连接的 Outlook 或 Google 账号，而不只是来信所在的邮箱。默认依次为：本次运行中上次选择的日历、来信所在的邮箱、第一个可写的日历。换了日历后，已加入的卡片可以再加入一次。

### 从邮件加日程（2026-12-02）

**AI 分析时找出日程。** 来信提到会议、通话、预约、行程等有具体日期的安排时，“AI 分析”在摘要下方列出日程卡片：标题、换算成本机时区的时间、地点和来信原句。

- **Outlook 账号**：点“加入日历”用 Graph `POST /me/events` 直接写入回信账号的默认日历，并更新本地日历缓存，日历页立即可见。按钮随后变为“已加入”。同一日程的 `transactionId` 由邮件和日程内容算出，重复提交不会重复创建。旁边的“导出 .ics”可改用日历文件。
- **Google 登录的 Gmail 账号**：点“加入日历”直接写入 Google 主日历并更新本地日历缓存。事件 ID 由日程标识算出，重复提交会改写同一项而不会重复创建。较早连接、只有只读权限的账号改用 `.ics`，并提示重新连接。
- **应用专用密码的 Gmail 账号、单独打开的邮件**：生成 iCalendar 文件（`.ics`），交给系统默认的日历应用（Outlook、Windows 日历、macOS 日历等）打开，由用户在导入窗口中确认保存。
- **权限**：登录时申请 `Calendars.ReadWrite`（含读取），取代原来的 `Calendars.Read`。刷新令牌时只请求这份令牌已同意的那一级：读写、只读或不请求。所以只同意过只读的账号照常同步邮件、查看日历。这类账号加日程时改用 `.ics`，并提示在“设置 › 邮箱账号”中重新连接，重新连接后即可直接写入。

- 日程和问题在同一次分析中得出（`Analysis.events`，最多 3 项），不多花一次调用。模型按来信原样给出时间（`YYYY-MM-DDTHH:MM` 或全天 `YYYY-MM-DD`），按信头日期推算“周四”“明天”；来信写明时区时给出 UTC 偏移，否则按本机时区理解。只提议了一个具体时间的会议也算；列出多个备选时间让收信人挑的不算。
- 校验：日期必须真实存在，结束早于开始时当作没写，时区写法无法识别的一项丢掉（宁可不建，也不建在错误的时间），原句须在来信中核对到才显示。格式不对的日程只丢掉那一项，不影响整次分析；较早的模型输出没有 `events` 也照常解析。
- 来信时区与本机不同时，卡片注明来信中的原始时间。没写结束时间的定时日程默认一小时，并在卡片上说明。日程备注写明来自哪封邮件和原句。
- `.ics` 由 `mail_sync::calendar::to_ics` 生成（RFC 5545：UTC 时间、全天日程用 `VALUE=DATE`、TEXT 转义、按 75 字节折行），写到临时目录的 `parley` 子目录。Windows 用 `explorer` 按默认程序打开，macOS 用 `open`，Linux 用 `xdg-open`；设置 `PARLEY_OPEN_WITH` 可改用指定程序（验收时用来记录打开的文件）。
- 命令行 `analyze` 也列出日程。`samples/expectations.json` 可为样例写日程数量的允许范围（Maya 的来信 1 项，收据 0 项）。
- 模拟 Graph 服务新增 `POST /v1.0/me/events`（只收 UTC 时间，没有 `Calendars.ReadWrite` 时返回 403，同一 `transactionId` 返回已建的事件）；`calendarView` 接受只读或读写权限。`crates/mail-sync/tests/calendar.rs` 覆盖直接写入（定时和全天）、重复提交不重复创建、缓存更新，以及“只读登录照常读取、加日程时提示重新连接”。
- 在 Linux 桌面上实际确认过：
  - 用假的 `ollama`：卡片显示正常，Gmail 或单独打开邮件时生成的 `.ics` 时间正确（北京时间 15:00 → `070000Z`）。
  - 连接模拟 Outlook 账号：点“加入日历”后经本机 PKCE 登录写入日历，卡片显示“已加入 Outlook 日历”，切到日历页可在当天看到这项日程。

### Outlook 日历、新邮件通知、托盘与开机自启（2026-12-01）

**Outlook 日历（只读）。** 点左侧的 Calendar 按月查看日程（每行一周，周一开始），可切换上个月、本月、下个月并手动刷新。每格列出当天前三项安排，其余显示为“还有 N 项”；点某一天在表格下方查看当天全部安排的时间、地点和组织者，点灰色的前后月日期会翻到那个月。时间换算为本地时区；全天事件按日期显示，可跨多天；已取消的事件划掉，暂定、外出、空闲、在别处办公带标记。多个邮箱时注明来源，使用 Google 登录的 Gmail 账号也会显示账号下的全部日历，应用专用密码账号会显示连接提示。显示日历时邮件各栏隐藏，编辑器和草稿保留。

- 每次同步时，Outlook 账号顺带用 Graph `calendarView` 刷新日历，范围为今天前 42 天到后 70 天（覆盖本月和下个月的整张月表格），缓存到邮箱目录的 `calendar.json`（先写临时文件再改名），离线也能查看。翻到范围以外的月份时直接读取服务器。请求带 `Prefer: outlook.timezone="UTC"`，由界面换算本地时间。
- 登录时多申请 `Calendars.Read`。令牌记录服务端授予的权限（`Tokens.scope`）。刷新令牌时只请求已授予的日历权限：较早登录的账号如果请求未同意的权限，微软会拒绝刷新，连邮件也无法同步。所以这些账号照常同步邮件，日历提示“请在‘邮箱账号’中重新连接”，重新连接后即可读取。
- 模拟 Graph 服务新增 `calendarView`（UTC、分页），按访问令牌的权限返回 403；刷新时请求未同意的权限返回 `invalid_grant`（AADSTS65001），与微软一致。`crates/mail-sync/tests/calendar.rs` 覆盖分页、全天事件、已取消事件、缓存，以及“旧登录照常同步邮件、重新连接后读取日历”。

**新邮件通知。** 同步后，收件箱中新出现、未读、且不是自己发出的邮件弹出系统通知：一封时写发件人和主题，多封时合并为“N 封新邮件”。窗口在前台时不弹；某个邮箱首次同步（同步前为空）时不弹。可在托盘菜单关闭，设置保存在 `settings.json` 的 `mute_notifications`。Windows 上用 Toast；其他平台暂不显示。安装包注册 parley 自己的 AppUserModelID 之前，通知借用 PowerShell 的身份，显示为“Windows PowerShell”。

**托盘与开机自启（Windows）。** 关闭窗口后缩到托盘（`WindowCloseBehaviour::WindowHides`），继续定时收信；左键点托盘图标回到窗口。托盘菜单：打开主窗口、立即同步、新邮件通知、开机时启动、退出。开机自启在 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 中登记当前程序加 `--hidden`，启动后只在托盘中运行。托盘图标创建失败时恢复“关闭即退出”。macOS 和 Linux 保持关闭即退出。

**单实例。** 正常启动（不带开发用参数，可带 `--hidden`）时，同一配置目录只运行一份。第一份持有配置目录中 `instance.lock` 的文件锁，并在回环地址的随机端口（写在 `instance.port`）等待。再次启动时拿不到锁，就发送 `show` 请已有窗口显示出来，然后退出；如果再次启动的也是 `--hidden`（开机自启），只退出、不打扰。只接受这一条请求，其他内容忽略。带 `--mailbox`、`--account` 等开发参数启动时不受限制，桌面验收脚本照常运行。按人列表为空时的界面也有“日历”入口。

在 Windows 上用模拟服务实际确认过：再次启动唤出缩在托盘中的窗口，且只保留一个进程；空邮箱界面打开日历；日历周视图（本地时区、全天、取消、标记）；范围外的周读取失败时显示原因；关闭窗口后进程仍在、点托盘图标回到原界面；`--hidden` 启动只显示托盘图标；同步到新邮件后通知中心出现该通知（当时开着“勿扰”，没有弹出横幅）。

**尚未验证或已知限制**：托盘右键菜单和“开机时启动”的注册表写入未实机点过；从通知中心点击借用 PowerShell 身份的通知不会回到 parley（横幅点击未测）；真实 Outlook.com / Microsoft 365 的日历授权（组织账号可能需要管理员同意）。

### 文件夹区：归档、垃圾邮件、已删除（2026-12-01）

左栏底部有三个入口，显示各自的封数。点开后左栏列出该文件夹的邮件，阅读区显示原文和“移回收件箱”按钮（垃圾邮件为“不是垃圾邮件，移回收件箱”，已删除为“恢复到收件箱”）。查看文件夹时隐藏回信面板，编辑器和草稿保留。按人列表为空（例如邮件全部归档）时仍可打开文件夹区。

- **同步**：Outlook 增加 `archive`、`junkemail`、`deleteditems` 三个 delta 文件夹，邮箱没有“存档”时（部分组织邮箱）跳过并在下次同步再检查。Gmail 按 SPECIAL-USE 找 `\Junk`、`\Trash`；归档邮件在“所有邮件”中用 `X-GM-RAW "-in:inbox -in:sent -in:drafts -in:chats"` 筛出。时间范围与其他文件夹相同。
- **存储**：检查点的 `filed` 记下每个文件夹的邮件键，与该文件夹的同步一起提交。`visit_placed` 返回每封邮件的位置（对话、草稿或三个文件夹之一），按人列表只用对话中的邮件。草稿同步仍把文件夹区的邮件当作原信，原信被归档后回信草稿照常同步。
- **搜索**：本地搜索包括归档，不含垃圾邮件和已删除；归档结果带“归档”标记，点开在阅读区单独显示。
- **移回收件箱**：Outlook 用 `POST /me/messages/{id}/move`（移动后 id 改变）。Gmail 对归档邮件 `UID COPY` 到收件箱，即加上收件箱标签：从“所有邮件”移出会删除邮件。垃圾邮件和已删除用 `UID MOVE`。都要核对 UIDVALIDITY，完成后立即同步该邮箱。

`crates/mail-sync/tests/folders.rs` 对两套模拟服务走完整流程。模拟服务新增 `UID COPY`/`UID MOVE`、Graph `move` 和管理接口 `POST /mock/file/{id}/{folder}`（原地移动，便于演示和验收脚本）。在 Windows 上实际操作过三个文件夹、移回收件箱，以及从搜索结果打开归档邮件。

### 首次同步进度与中断恢复（2026-12-01）

Outlook 首次同步把每页邮件、未读状态、草稿索引和下一页地址一起提交到 SQLite，收到最后一页才保存增量同步地址。Gmail 每批取最多 50 个 UID，并记录已下载的邮件；需要清理旧 UID 时仍按文件夹提交。账号清单与凭据在首次同步成功后保存，中断后须重新连接同一邮箱。桌面按钮显示本次下载数，重新连接时从零计数。

模拟服务测试分别在 Outlook 第二页和 Gmail 第 51 封下载时中断，重新打开缓存，核对已提交封数和后续下载量。真实邮箱的中断恢复仍待验证。

### 真实 Outlook.com 账号接入（2026-12-01）

在 Windows 桌面端用个人 Outlook.com 账号实测“邮箱账号 → 连接邮箱”，发现并修复三个问题，之后登录、首次同步、保存账号和令牌全部成功：

1. **浏览器授权后一直停在“正在连接并同步…”**：Edge / Chrome 会先打开不发送请求的预连接，旧的回调监听逐个阻塞读取，被空连接卡住，真正带授权码的回调永远读不到，5 分钟超时也不生效。`oauth.rs` 改为非阻塞轮询所有连接，谁先送来完整请求头就处理谁。单元测试模拟“先空连接、再回调”。
2. **首次同步整个邮箱，耗时很长且无进度**：Outlook 原先不限时间。现在首次 delta 查询带 `$filter=receivedDateTime ge …`，默认最近 7 天（`DEFAULT_OUTLOOK_SYNC_DAYS`）；之后的 deltaLink 沿用同一范围。账号文件可写 `"days": N`，`0` 表示全部（与 Gmail 相同语义，Gmail 默认 90 天）。旧版本文件名恢复仍列出整个文件夹。模拟 Graph 服务忽略 `$filter`，时间范围只在真实服务上生效。
3. **“系统凭据管理器不可用：… longer than platform limit of 2560 chars”**：Windows 凭据管理器每条最多 2560 字节（UTF-16），微软的访问令牌加刷新令牌远超此限制。`credentials.rs` 把超过 600 个字符的值分段保存：主条目 `outlook:<地址>` 记下段数，各段存于 `outlook:<地址>#0`、`#1`…；变短时清理多余分段，缺段时提示重新连接。短的 Gmail 应用专用密码保持原样。单元测试用同样 2560 字节限制的内存存储验证。

**尚未验证**：重启后从分段凭据读回令牌、免登录同步；访问令牌过期后的后台续期；真实 Outlook 的发信、草稿同步、服务器搜索；Microsoft 365 组织账号（可能需要管理员同意）。

### 发件别名与草稿（2026-12-01）

在“设置 › 邮箱账号”中展开某个账号的“别名”，每行填一个已在邮箱服务商配置的地址并保存。按人浏览和“回复所有人”会把这些地址视为自己，适用于单账号和“全部邮箱”视图。重复地址和主地址会自动合并。已有草稿中的收件人仍按保存的内容恢复。

写新邮件、转发或回复时，可在草稿顶部的“发件地址”选择当前邮箱的别名。默认使用主地址；更换发件邮箱后，使用新邮箱的主地址。本地草稿、冲突副本和邮箱草稿都保存发件地址。另一台设备尚未配置该别名时，草稿会显示原地址；选择主地址或在该设备配置别名后即可发送。

Gmail 和 Outlook 模拟测试覆盖了两台设备恢复草稿、用别名回复、转发草稿保留别名，以及将新邮件从别名切回主地址再发出。真实服务商是否按所选地址投递仍待验收。

### 下一步

原生界面已切换。还需在 Windows 讲述人中确认富文本正文的连续朗读，并在无硬件 GPU 的环境中验证渲染。确认不再需要回退后，删除 WebView 前端。见 [Dioxus Native 迁移计划](docs/dioxus-native-migration.md)。

1. 申请 SignPath Foundation 的开源项目代码签名；获批后在仓库配置机密和变量，签名正式版本。
2. 手动运行一次 Release 工作流，检查在 GitHub Windows 运行器上构建安装包和安装、卸载冒烟测试；再用预发布标签（如 `v0.1.0-rc.1`）走一遍 Release 草稿。
3. 在 Windows 10 22H2 上验证全新安装、升级和卸载；在 winget 上验证安装与升级（需要签名版本和 `WINGET_TOKEN`）。
4. 继续真实 Outlook.com 验收：重启后复用登录、后台续期、回信与新邮件发送、草稿跨设备同步、服务器搜索；重新连接后授权并读取日历。
5. 用真实 Gmail 和 Microsoft 365 账号验收首次授权、续期、草稿（含 Gmail 网页版是否保留 `X-Parley-Draft` 信头）和回信。
6. 用真实邮箱的已授权别名各发一封测试邮件，在收件端核对 From，并检查网页草稿箱。
7. 实机检查托盘右键菜单（立即同步、通知开关、开机时启动、退出）和重启后的开机自启。
8. 在真实 Gmail 和 Outlook 上验收文件夹区：网页版归档、标为垃圾邮件、删除后同步，再从 parley 移回收件箱；确认 Gmail 的 `X-GM-RAW` 归档查询与网页版一致。

M1 剩下的待做事项需要 Windows / macOS 真机；M0 未完成的三项可在具备条件的环境中随时补做。

### 待做清单

**M0**（需要换环境）：
1. Ollama 安全验收：`PARLEY_LIVE=ollama PARLEY_LIVE_MODEL=<模型> cargo test -p ai --test live_cli --test live_samples -- --ignored`，并试 `parley reply --backend ollama --model <模型>`，重点确认 `ollama run --format json` 输出稳定通过校验、流式输出逐步显示正文。
2. Codex：需要 OpenAI 账号。能完全关闭命令执行工具并限制文件读取时把 `CliKind::Codex.safety()` 改为 `Enforced` 并补测试，否则保持默认拒绝；同时补充 PLAN 第 4 节的 Codex 条款说明。
3. Windows 上用真实的 npm 版 `claude` 跑一次 `live_cli`（CI 已用假 `.cmd` 验证参数传递）。

**M1**（需要 Windows / macOS 真机）：
1. 来信链接：确认 WebView2 / WKWebView 上 iframe 内的导航（包括自定义协议 `parley-mailto:`）会进入应用的导航处理，而不是交给系统。
2. 撤销/重做：Linux 上 Ctrl+Z 没有撤销刚输入的文字，需查明原因并在 WebView2 上验证；填入 AI 草稿和采用改写会清空浏览器的撤销记录，需要应用自己提供“撤销 AI 修改”。
3. Windows 上中文输入法组字时不被读回和写回打断；`execCommand` 在 WebView2 上的行为。
4. 在 Windows 和 macOS 上运行 `--selftest`（目前只在 Linux CI 上跑）。

**M3**：
1. 发件别名的真实邮箱投递验收。
2. Outlook 首次发送尚未同步过的本地草稿时，若新建服务端草稿后发送失败，重试还需关联该草稿。
3. 密送、自己添加附件。

**M4**：
1. 通知点击回到对应邮件：安装版已使用 parley 自己的身份显示通知；从通知中心点击仍需注册 COM 激活器（快捷方式的 ToastActivatorCLSID）。
2. 为文件夹区和日历补 Linux 桌面验收脚本（参照 `scripts/desktop-search-test.py`，用 `/mock/file` 和模拟日历事件），加入 CI。

**M5**：
1. 安装程序的简体中文界面（Inno Setup 的简体中文语言文件为社区维护，需审阅后加入）。
2. 自动更新已实现，待在 Windows 上实机验收：下载、三种安装时机、安装失败后的重新打开；代码签名获批后，安装前再核对安装包的 Authenticode 签名。
3. 可选把命令行 `parley.exe` 加入当前用户的 PATH。

**其他**：
- HTTPS 目前使用 ureq 内置的 Mozilla 根证书，计划改为系统证书库（企业网络常有自定义根证书）。
- 搜索：按发件人、日期、附件筛选；附件文件名和内容的索引；滚动时加载更早的邮件；服务器搜索下载的邮件在服务器删除后按需清理。

### 已知问题

- 在 Linux Xvfb 中用 xdotool 每 2 毫秒输入一个字符并立即点击下一字段时，观察过正文或抄送不完整；等待当前字段写入后再切换的对照测试通过。
- 交互式 `reply` 的选项编号由模型给出（`a`、`b`…）；输入恰好等于某个选项编号的自写文字会被当作选项。
- 改写时模型偶尔会润色未改变的句子；修改对比会把这些改动显示出来，由用户决定是否采用。
- 同一段落里既有格式又被 AI 改写时，这一段的格式会丢失。

## 功能实现说明

### AI 辅助（`crates/ai`）

- `Assistant::analyze`：判断是否需要回复，列出问题、选项和原句；原句必须在来信中出现，否则丢弃。
- `Assistant::draft`：按决定生成草稿和回译；决定可以是选项、自写意图（可中文）或“稍后答复”。
- `Assistant::revise`：以当前草稿为基础整篇改写，返回修改对比。传入生成依据 `DraftBasis`，提示词把每个问题标为 `[CHANGED]` 或 `[UNCHANGED]`，只改动变化了的决定，保留用户手改内容。
- 流式输出（`draft_streaming` / `revise_streaming`）：Claude Code 用 `--output-format stream-json --include-partial-messages`，从 `input_json_delta` 拼出 JSON，再用 `partial_string_field` 取出不完整 JSON 里的 `body`；Ollama 直接读取流式 JSON 文本。
- Windows：目标是 npm 的 `.cmd` 批处理文件时，把参数里的换行压平（`batch_safe_args`）。`crates/ai/tests/windows_cmd_shim.rs` 用与 npm 相同结构的假 `.cmd` 验证含换行、引号、`%`、`&`、JSON 的参数和中文标准输入能完整传递。
- 已用本机 Claude Code 2.1 验证：样例分析、中文决定生成英文草稿与回译、手改后只改会议决定时手改被保留、收据判断为不需要回复、法语邀请生成法语草稿；8 封样例回归全部符合预期；流式输出约 3 秒开始显示正文。

### 桌面界面（`crates/desktop`）

- **布局**：左侧导航和按人对话列表，中间时间线，右侧回信面板（收件人和写信框）。回信面板默认收起，只浏览邮件时时间线占满右侧；点邮件上的“回复”（或按 `r`）或在 AI 分析中生成草稿时才展开，“收起”后写好的内容保留。写到一半去看其他邮件时回信面板收起，草稿照常保存；回到这封原信时自动展开，接着写。转发同理：切换到其他邮件时收起，回到原信时重新打开。
- **邮件信头的按钮**：每封邮件右上角依次是“未读 / 标为已读”、AI 操作、“回复”、“转发”。“回复”和“转发”是固定的系统操作；AI 操作默认是“AI 分析”（只有收到的邮件有）、“翻译”和“生成日程”，在“设置 › 邮件操作”中配置。
- **邮件操作**（`actions.rs`）：在“设置 › 邮件操作”中勾选显示哪些 AI 操作，用 ↑↓ 调整顺序，改名（留空时用默认名称），“恢复默认”回到默认的三个。内置操作不能删除，只能隐藏。“添加操作”新建自定义操作：写好名称和给 AI 的说明（例如“列出邮件中所有的金额和截止日期”）后出现在邮件信头，点击后把说明和这封邮件交给当前 AI 连接，结果以文字显示在邮件下面。“生成日程”从邮件中提取时间、地点等信息（会议、预约、行程、截止日期等，最多 5 项），列出日程卡片，确认后“加入日历”（规则同 AI 分析中的日程）。这两类结果都可“重新运行”或收起，按邮件保留，切换邮件再回来仍在。没有改动时不写入设置文件；保存的清单缺少新的内置操作时自动补在末尾。
- **AI 分析**（`ai_panel.rs`）：点邮件上的“AI 分析”，这封成为当前邮件，结果显示在它的信头下面：摘要、问题、原句和选项（含“稍后答复”和自写意图）、日程，可补充说明、选语气。来信语言与界面语言不同时提示“翻译全文”。点“生成草稿”才展开回信面板，草稿边生成边写进写信框并提供回译；已有草稿时变为“按新选择改写”，以写信框当前内容为基础改写并显示修改对比，由用户“采用”或“放弃”。判断为不需要回复的邮件只显示摘要，需要时点“仍要起草回信”。分析结果按邮件保留，切换到其他邮件再回来仍在；模型调用在后台线程执行。
- **翻译**（`translate.rs`）：点邮件上的“翻译”，用当前 AI 连接把这封邮件译成界面语言，原来的排版不变：清洗后的 HTML 按块级标签拆成段落，段内的粗体、链接、换行等行内标签换成 `<1>…</1>`、`<2/>` 编号标记交给模型，译完换回原标签，所以表格、样式、图片和链接都保持原样。长邮件按约 4000 字分批请求，译好一批显示一批。译好后按钮变为“显示原文”/“显示译文”，切换不用重新翻译；译文按邮件保留，界面换语言后需重新翻译。翻译与 AI 分析分开调用，分析不因翻译变慢。模型漏掉或多出标记时，该段改为不带段内格式的译文。
- **自动分析**（PLAN 第 1 节）：默认手动，在邮件上点“AI 分析”才分析。可在“设置 › AI 设置”中为当前 AI 连接开启“选中收到的邮件时自动分析”，旁边说明来信会发给哪里（云端或本机），订阅套餐登录的连接另有条款提示。选择按连接保存在 `Parley/settings.json`（系统配置目录，可用 `PARLEY_CONFIG_DIR` 覆盖）。
- **HTML 来信隔离**（`html.rs`）：ammonia 清洗（保留表格、内联样式和 `<style>`，去掉脚本、事件属性、表单、嵌入框架、`javascript:` 与 `data:` 链接）→ 包装成独立文档并注入 CSP（图片来源按“设置 › 通用”中的“自动加载外部图片”切换，默认加载）→ 空 `sandbox` 的 iframe。`--selftest` 用恶意来信对比清洗与未清洗两种渲染，确认来信脚本一个都没运行、应用页面读不到 iframe 内容。
- **来信链接**：iframe 内导航（`<base target="_self">`）被 Dioxus 的导航处理拦截，交给系统浏览器。`scripts/desktop-link-test.sh` 在 Linux CI 中用 xdotool 真实点击并用假浏览器记录。
- **写信框**（`composer.rs`）：输入、光标、输入法交给 contenteditable，其余由 Rust 负责，不引入 JS 编辑器库。格式命令经 `document.execCommand`；每次输入和输入法组字完成后读回 HTML 并按白名单清洗，粘贴后清洗写回；`html_to_text` 生成纯文本部分。采用 AI 改写时 `merge_formatting` 按段落对齐，文字没变的段落沿用原 HTML。

### 对话归组（`crates/conversation`）

实现 PLAN 第 2 节“新来的一封信放到哪儿”，`group(邮件, 自己的地址)` 是纯函数，每次同步后整体重算：

- 回复跟随父邮件，中途增减 Cc 也不拆分；父邮件不在本地时按参与人归组。
- 转发新开对话并记录来源（`forwarded_from`），对转发的后续回复留在新对话。
- 新邮件按直接参与人（发件人和 To，去掉自己及别名，不区分大小写）匹配，只增减 Cc 时沿用同一对话；同一个人的多个地址不合并。
- 按 UTC 时间处理，输入顺序颠倒也能正确跟随父邮件；对话内按标准线程分话题，`base_subject` 去掉 Re:/Fwd:/回复：/转发：等前缀。

### 收信同步（`crates/mail-sync`）

- **Outlook**：`oauth.rs` 授权码 + PKCE，在回环地址随机端口监听回调（非阻塞轮询，见“最近进展”），校验 `state`，刷新令牌；申请委托权限 `User.Read`、`Mail.ReadWrite`、`Mail.Send`、`Calendars.ReadWrite`（较早的登录可能只有 `Calendars.Read`）、`offline_access`；令牌记下服务端授予的权限，刷新时只请求已授予的日历权限（见“最近进展”）。桌面与命令行内置 parley 的公共客户端 ID（构建时可用 `PARLEY_OUTLOOK_CLIENT_ID` 覆盖）。`outlook.rs` 按文件夹（收件箱、已发送、草稿，以及存档、垃圾邮件、已删除邮件）走 Graph delta 增量同步，首次默认最近 7 天，跟随 nextLink、保存 deltaLink，下载 MIME 原文；令牌过期或 401 时刷新重试一次。
- **Gmail**（`gmail.rs`）：async-imap，按 SPECIAL-USE 找收件箱、已发送、草稿、垃圾邮件和已删除；“所有邮件”只用 `X-GM-RAW` 筛出归档的邮件，以免重复下载；以 `X-GM-MSGID` 去重；按 UID 增量同步，`UIDVALIDITY` 变化时重同步该文件夹；默认最近 90 天。真实 Gmail 走 993/465 TLS（rustls + ring），明文只用于本机模拟服务。
- **本地存储**（`crates/mail-store`）：每个邮箱目录一份 `parley.sqlite3`，原始 MIME 和该文件夹的同步检查点在同一事务中提交，出错一起回滚。首次打开旧目录时导入 `.eml` 和 `sync-state.json`；旧 Outlook 文件名可能丢失原始 ID 时重新列出文件夹恢复。
- **凭据**（`credentials.rs`）：`keyring` 3（Windows 凭据管理器、macOS 钥匙串、Linux Secret Service），服务名 `Parley`，条目 `outlook:<地址>` / `gmail:<地址>`，长值分段保存（见“最近进展”）。每次同步后保存轮换后的刷新令牌。Gmail 应用专用密码按“环境变量 `PARLEY_GMAIL_APP_PASSWORD` → 凭据管理器 → 提示输入”取得，不放在命令行参数里。已在真实 gnome-keyring 下验证第二次起不再登录或输入密码。
- **账号文件**（`account.rs`）：JSON 只写连接信息，例如 `{"kind":"outlook","address":"…","client_id":"…","days":7}`、`{"kind":"gmail","address":"…","mock":"127.0.0.1:1143:1025","days":0}`。桌面的 `accounts.json`（配置目录）记录各账号的连接信息、缓存目录、签名和当前视图。
- **未读状态**：Gmail 随同步查询收件箱未读 UID，写回前检查 UIDVALIDITY 并读取旗标确认；Outlook 从收件箱 delta 响应取得 `isRead`。“标为已读”在服务器确认后才更新本地。

### 发信与草稿

- **回信**（`compose.rs`）：lettre 生成 MIME，主题加 `Re:`，带 `In-Reply-To` / `References` 和预先生成的 `Message-ID`，纯文本 + HTML。Outlook 用 `createReplyAll` → `PATCH` → 发送草稿；Gmail 经 SMTP 发出（Gmail 自动存入“已发送”）。
- **发送中断**（`send.rs`，PLAN 第 1 节）：出错或没有收到确认时按 Message-ID 到“已发送”核对，结果为“已发送”“已发送（核对后确认）”“未发送（可重试）”“可能已发送”。
- **写新邮件与转发**：左上“写信”打开新邮件面板，“全部邮箱”视图可选发件账号；时间线每封邮件有“转发”。Outlook 先建草稿（`POST /me/messages` 或 `createForward`）再发送，重试沿用同一草稿；Gmail 用本地原信 MIME 生成转发并附上原信附件。来信中的 `mailto:` 清洗时改写为 `parley-mailto:`，点击后按 RFC 6068 预填新邮件。
- **本地草稿**：回信草稿存于邮箱目录的 `reply-drafts.sqlite3`，新邮件和转发草稿存于 `new-drafts.sqlite3`，输入时自动保存，保存前核对版本以免覆盖另一窗口的修改。备份邮箱时一并备份这两个文件。
- **邮箱草稿同步**：点“同步”或定时同步时，草稿写入服务商草稿箱，另一台设备可继续编辑。`new-drafts.sqlite3` 的 `remote_new` 表记录上次同步的版本，三方比较：只有服务端改过则采用服务端；两边都改过则采用服务端、本地另存一份副本；服务端草稿消失时，本地没改则删除、改过则保留。Outlook 按 Graph ID 和 ETag 识别；Gmail 草稿带 `X-Parley-Draft` 信头，替换时先追加新版本再删旧 UID，中断后下次同步补做清理。带密送、多个正文或无法还原附件的服务端草稿不导入。
- **签名**：在“设置 › 邮箱账号”中按账号设置；新邮件、回复、转发和 `mailto:` 草稿自动带上，切换发件账号时替换未改动的签名；AI 起草和改写保留末尾签名段。

### 搜索

- **本地搜索**：左栏搜索框，停顿约 0.15 秒后后台查询，结果按时间倒序并高亮命中词；点结果打开所在对话并展开该邮件。归档的邮件也在结果中（带“归档”标记，在阅读区单独打开）；垃圾邮件、已删除和草稿不搜。每个词都要出现在主题、发件人/收件人/抄送或正文中，不区分大小写，双引号包住的词组按原样匹配，中英文按子串查找。
- **索引**（`mail-store/src/search.rs`）：SQLite FTS5 trigram 索引，与邮件写入在同一事务中更新；不足三个字符的词改用 LIKE。没有数据库的目录在内存中建立同样的索引。
- **服务器搜索**：配置了账号时可“在服务器上搜索更早邮件”。Gmail 在“所有邮件”中用 `X-GM-RAW`（排除草稿），Outlook 用 Graph `$search`；每个账号取最新 50 封，只下载本地没有的邮件并写入数据库，之后增量同步不会删除它们。

### 文件夹区、日历、通知与托盘

- **文件夹区**（`desktop/src/folders.rs`）：检查点 `filed` 记录归档、垃圾邮件、已删除中的邮件键；桌面按 `mail_store::visit_placed` 的位置把这些邮件从按人列表中分出。“移回收件箱”经 `SyncConnection::restore_to_inbox` 完成后同步该邮箱。
- **日历**（`mail-sync/src/calendar.rs`、`desktop/src/calendar.rs`）：`OutlookClient::calendar_view` 读取 `calendarView`（UTC、分页）；`SyncConnection::sync_calendar` 把默认范围写入 `calendar.json`。界面用 jiff 按系统时区（含夏令时）划分周和天，全天事件按日期判断。从邮件加日程：`OutlookClient::create_event`（`POST /me/events`）与 `SyncConnection::add_event`（并更新缓存），`calendar::to_ics` 生成 `.ics`；桌面的换算和打开在 `desktop/src/event.rs`。chrono 已被标为停止维护，cargo-deny 不允许直接依赖它。
- **通知**（`desktop/src/notify.rs`）：`fresh_mail` 比较同步前后的邮件和收件箱未读标记，选出要通知的邮件；Windows 用 `tauri-winrt-notification` 显示 Toast。
- **托盘**（`desktop/src/tray.rs`）：Dioxus 自带的 tray-icon；图标由代码绘制（深绿底白色信封）。“开机时启动”用 `windows-registry` 写当前用户的 Run 键，启动参数 `--hidden`。菜单中显示当前版本，下载好更新后变成“重启并更新到 x.y.z”。
- **自动更新**（`desktop/src/update.rs`）：ureq 查询 `releases/latest`，semver 比较版本，sha2 边下载边核对；安装包参数与 `packaging/windows/parley.iss` 的 `/LDUPDATE`、`/LDRELAUNCH`、`/LDHIDDEN` 对应。

### 发布

- **版本**：发布时自动生成，为工作区 `Cargo.toml` 中 `version` 的“主.次”加上 main 的提交数（如 `0.1.123`）。升主版本或次版本时改 `Cargo.toml` 的 `version`，修订号部分不用管。标签 `v<版本>` 由工作流创建。
- **流程**：合并或推送到 main → `release.yml` 构建、签名（已配置时）、冒烟测试，同时等待 CI → CI 通过后发布 Release → 已安装的客户端在 6 小时内下载并在重启时自动更新。winget 提交需手动运行 `winget.yml`（正式版本且签名有效）。
- **winget 清单**：模板在 `packaging/winget/`，包标识 `Parley.Parley`，类型 `inno`、按用户安装；`render.ps1` 填入版本、安装包地址和 SHA256。
- **安装包 AppId**：`{6279795B-95D0-421E-A8DF-DBCD5819449A}`，升级和 winget 的 ProductCode 依赖它，不能修改。

## 许可证

本项目以 [GNU General Public License v3.0 or later](LICENSE)（GPL-3.0-or-later）发布。
