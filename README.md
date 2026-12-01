# email-client

Letterdesk（暂名）：用 Rust 编写的开源桌面邮件客户端，按人浏览往来，并用 AI 辅助阅读和回复邮件。方案见 [docs/PLAN.md](docs/PLAN.md)。

当前可在桌面端按人浏览和搜索邮件，写新邮件和转发，用 AI 辅助起草并发送回信。Outlook 和 Gmail 已通过模拟服务联调，真实账号验证仍待完成。同步数据保存在本地 SQLite 邮箱，也可直接打开样例 `.eml`。

## 实施进度（交接说明）

> 这一节是给下一次实施（人或 AI Agent）的交接说明。**每次实施结束时更新这一节**：把完成的事项移到“已完成”，写下验证方式和新发现的问题，再把“下一步”调整为接下来最该做的事。

### 工作约定

- 产品与设计决定以 [docs/PLAN.md](docs/PLAN.md) 为准；与它不一致时先改方案，再改代码。
- 直接提交并推送到 `main`，不开 PR。推送前在本地运行：`cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。推送后确认 GitHub Actions 的 CI 通过。
- 涉及 AI 调用的改动，在有已登录 CLI 的环境中运行一次安全验收测试（见下文“测试”）。
- 文档和界面文字用简体中文；代码标识符用英文。

### 里程碑

| # | 里程碑 | 状态 |
|---|---|---|
| M0 | AI 命令行原型 | 完成；Ollama、Codex、Windows 真机实测待具备条件的环境补做 |
| M1 | Dioxus 界面原型：Rust 自研富文本编辑器、HTML 邮件隔离 | 进行中：两项高风险验证已通过，见“M1 进展” |
| M2 | 收信与按人浏览（Outlook / Graph、Gmail / IMAP） | 进行中：按人浏览、模拟邮箱增量同步、SQLite 存储、收件箱未读状态、本地全文搜索和服务器搜索已完成 |
| M3 | 发信与草稿同步 | 进行中：回信、新邮件与转发、`mailto:` 链接、本地草稿与 Outlook、Gmail 回信草稿箱同步已通过模拟服务验收 |
| M4 | 多账号、Outlook 日历（只读）、签名、通知与托盘 | 已支持添加和切换账号、跨账号按人浏览、从原信邮箱回信和按账号设置邮件签名。发件别名、日历和托盘待做 |
| M5 | 签名安装包，GitHub Releases 与 winget 发布 | 未开始 |

### M0 已完成

- `mail-core`：解析 `.eml`；去掉引用历史（`strip_quoted`）；按“回复所有人”规则确定收件人（Reply-To 优先，去掉自己和重复地址）。
- `ai`：
  - `Assistant::analyze`：判断是否需要回复，列出问题、选项和原句；原句必须在来信中出现，否则丢弃。
  - `Assistant::draft`：按决定生成草稿和回译；决定可以是选项、自写意图（可中文）或“稍后答复”。
  - `Assistant::revise`：以当前草稿为基础整篇改写，返回修改对比。传入生成依据 `DraftBasis`（生成当前草稿时的决定），提示词把每个问题标为 `[CHANGED]` 或 `[UNCHANGED]`，只改动变化了的决定，保留用户手改内容。
  - `cli::CliBackend`：调用本机 Claude Code / Ollama / Codex，遵守 PLAN 第 4 节的安全限制；Codex 标记为未验证，默认拒绝。
  - 流式输出：`Assistant::draft_streaming` / `revise_streaming` 在生成过程中回调已生成的正文。Claude Code 用 `--output-format stream-json --include-partial-messages`，从 `input_json_delta` 片段拼出 JSON，再用 `partial_string_field` 取出不完整 JSON 里的 `body`；Ollama 直接读取流式 JSON 文本。
  - Windows：目标是 npm 的 `.cmd` 批处理文件时，把参数里的换行压平（`batch_safe_args`），避免 cmd.exe 无法传递多行参数。
  - 提示词把邮件和草稿放在带随机标记的不可信数据分隔符内；输出按 JSON Schema 校验。
- `letterdesk` 命令行：`analyze`、`draft`、`revise`、交互式 `reply`；草稿边生成边显示；`draft` / `revise --out` 会在草稿旁保存 `<草稿>.basis.json` 作为生成依据。
- 样例邮件 8 封（`samples/`）及分析预期（`samples/expectations.json`）。
- 测试：单元测试 35 个；Windows 专用测试（`crates/ai/tests/windows_cmd_shim.rs`，用与 npm 相同结构的假 `.cmd` 验证含换行、引号、`%`、`&`、JSON 的参数和中文标准输入能完整传递）；对真实 CLI 的安全验收测试（`live_cli.rs`）和提示词回归检查（`live_samples.rs`），后两者默认忽略。
- CI：Windows / macOS / Linux 上运行 fmt、clippy、测试；`cargo-deny` 检查依赖许可与安全漏洞。

**已验证**（本机 Claude Code 2.1）：Maya 样例的分析、中文决定生成英文草稿与回译、手改 5%→3% 后只改会议决定时 3% 被保留、收据判断为不需要回复、法语邀请生成法语草稿；两项安全验收测试通过；8 封样例的回归检查全部符合预期且原句全部核对通过；流式输出在约 3 秒时开始显示正文（完整结果约 5 秒）。Windows CI 上假 `.cmd` 测试通过。

### M0 未完成（当前环境做不了，需要换环境）

1. **Ollama 实测**：本云端环境的网络策略拦截了 ollama.com 和 GitHub Releases 的下载，无法安装。需在装有 Ollama 的电脑上运行：`LETTERDESK_LIVE=ollama LETTERDESK_LIVE_MODEL=<模型> cargo test -p ai --test live_cli --test live_samples -- --ignored`，并试一遍 `letterdesk reply --backend ollama --model <模型>`。重点确认 `ollama run --format json` 的输出能稳定通过校验、流式输出能逐步显示正文。
2. **Codex**：需要 OpenAI 账号登录。确认能否完全关闭命令执行工具并限制文件读取；能做到就把 `CliKind::Codex.safety()` 改为 `Enforced` 并补测试，做不到就保持默认拒绝。同时补充 PLAN 第 4 节的 Codex 条款说明（需要读 OpenAI 的官方说明）。
3. **Windows 真机**：CI 已用假 `.cmd` 验证参数传递；仍建议在 Windows 上用真实的 npm 版 `claude` 跑一次 `live_cli`。

### M1 进展

`crates/desktop`（`letterdesk-desktop`）是界面原型：左侧导航（Mail / People / Calendar）、中间阅读区和“回复建议”面板、右侧写信框。首次直接启动时打开示例邮件，已有桌面账号时恢复上次邮箱；传入 `--mailbox` 可浏览邮箱，配合 `--account` 可同步和回信。

**AI 已接入界面**（`ai_panel.rs`）：点“分析这封邮件”后显示摘要、问题、原句和选项按钮（含“稍后答复”和自写意图输入框），可填补充说明、选语气；“生成草稿”把正文边生成边写进写信框，并提供回译；已有草稿时按钮变为“按新选择改写”，以写信框当前内容（含手改）为基础整篇改写，显示修改对比，由用户“采用”或“放弃”。模型调用在后台线程执行，经通道回到界面。`--autopilot` 会自动走一遍“分析 → 每题选第一个选项 → 生成 → 改选第一个问题 → 改写”，并把结果以 `AUTOPILOT {json}` 打印到标准输出，便于在无界面环境中检查。已用本机 Claude Code 实测：改选会议决定后，修改对比只涉及会议相关的句子，折扣段落保持不变。

**已验证的两项高风险设计**（`letterdesk-desktop --selftest` 自动检查，Linux CI 中在 Xvfb 下运行）：

1. **HTML 来信隔离**（`html.rs`）：ammonia 清洗（保留表格、内联样式和 `<style>`，去掉脚本、事件属性、表单、嵌入框架、`javascript:` 与 `data:` 链接）→ 包装成独立文档并注入 CSP（`default-src 'none'`，图片来源按“自动加载外部图片”开关切换）→ 放进空 `sandbox` 的 iframe。自检用一封恶意来信同时渲染“清洗后”和“未清洗、只靠 CSP + sandbox”两个 iframe，再加一个允许脚本的对照 iframe：只收到对照组的消息，来信中的脚本和事件处理一个都没有运行，应用页面也读不到 iframe 内容。
2. **Rust 负责的写信框**（`composer.rs`）：结论是“输入、光标、输入法交给浏览器的 contenteditable，其余由 Rust 负责”，不引入 JS 编辑器库。格式命令（粗体、斜体、下划线、列表、链接、清除格式）经 `document.execCommand` 执行；每次输入后 Rust 读回 HTML 并用白名单清洗，粘贴后清洗并写回；`html_to_text` 生成发信用的 text/plain 部分；“填入 AI 草稿”把纯文本转成段落。完全用 Rust 自绘编辑器（自己处理光标、选区、输入法）工作量过大，不建议。

**来信链接**：链接在来信 iframe 内导航（`<base target="_self">`），由 Dioxus Desktop 的导航处理拦截，交给系统浏览器打开，应用内不会加载外部页面。`scripts/desktop-link-test.sh` 在 Xvfb 下用 xdotool 真实点击链接，并用假浏览器（`$BROWSER`）记录打开的地址；已在 Linux CI 中运行。

**采用改写时保留格式**：`merge_formatting` 把写信框内容拆成顶层块（段落、列表、引用），与改写后的文字按段落对齐；文字没变的段落沿用原来的 HTML，改动的段落按纯文本重建。已用 `--autopilot` 实测：第一段手动加粗后改选会议决定并采用，粗体保留，只有会议相关段落被替换。限制：同一段落里既有格式又被改写时，这一段的格式会丢失。

**首次询问是否自动分析**（PLAN 第 1 节）：第一次使用某个 AI 连接时，回复建议面板先询问是否开启自动分析，并说明来信内容会发给哪里（云端服务或本机模型）；订阅套餐登录的云端连接默认建议“暂不开启”。选择按连接保存在本地设置文件（`settings.rs`，位于系统配置目录下的 `Letterdesk/settings.json`，可用 `LETTERDESK_CONFIG_DIR` 覆盖）；开启后打开邮件即自动分析，面板标题栏的“自动分析”开关可随时更改。已在 Xvfb 下用真实点击验证：选择被保存，开启后重启会自动分析。

**键盘快捷键**：在 Linux（WebKitGTK）上实测 Ctrl+B 可对选区加粗，纯文本部分同步更新。

**M1 待做**：

1. Windows（WebView2）和 macOS（WKWebView）上验证来信链接：确认 iframe 内的导航同样会触发导航处理并在系统浏览器打开；若不触发，需要改用其他方式（例如清洗时把链接改写为自定义协议，由应用处理）。`mailto:` 已改写为 `letterdesk-mailto:` 并由应用处理（见“写新邮件”），同样要在这两个平台确认自定义协议的 iframe 导航会进入导航处理，而不是被当作外部协议交给系统。
2. 撤销/重做：Linux 实测 Ctrl+Z 没有撤销刚输入的文字，需要查明原因（WebKitGTK 的按键绑定，或与读回同步有关），并在 WebView2 上验证。另外，填入 AI 草稿和采用改写时会整体替换编辑区内容，浏览器的撤销记录会被清空；需要应用自己保存“替换前”的版本，提供“撤销 AI 修改”。
3. 输入法与粘贴的真机验证（Windows WebView2）：中文输入法组字时不能被读回和写回打断；`execCommand` 在 WebView2 上的行为。
4. ~~`mailto:` 链接在 Letterdesk 里新建邮件~~ 已完成，见“写新邮件”。
5. Windows 和 macOS 上运行 `--selftest`（目前只在 Linux CI 上跑）。

### M2 进展

**对话归组**（`crates/conversation`）：实现 PLAN 第 2 节“新来的一封信放到哪儿”。`group(邮件, 自己的地址)` 是纯函数，每次同步后可整体重算：

- 回复跟随父邮件，中途增减 Cc 也不拆分；
- 转发一律新开对话并记录来源对话（`forwarded_from`），对转发的后续回复留在新对话，即使又抄送了原来的参与人；
- 另起的新邮件按直接参与人（发件人和 To，去掉自己及别名，地址不区分大小写）匹配，只增减 Cc 时沿用同一对话；
- 自己只在 Cc 里时同样按发件人和 To 归组；同一个人的多个地址不合并；回复的父邮件不在本地时按参与人归组；
- 邮件按时间（`mail-core` 新增的 UTC 时间戳）处理，输入顺序颠倒也能正确跟随父邮件；
- 对话内按标准邮件线程分话题，`base_subject` 去掉 Re:/Fwd:/回复：/转发：等前缀；对话按最近往来时间倒序。

12 个单元测试覆盖以上规则，其中一个用 `samples/` 的真实样例。

**按人浏览界面**（`crates/desktop/src/inbox.rs`）：`--mailbox 目录` 读取 SQLite 邮箱或目录中的 `.eml`，`--me` 指定自己的地址。左栏按最近往来列出对话：头像（按地址固定颜色）、参与人名字、第二行显示最近一封的 Cc（PLAN 的 `Cc 名字` 样式）或主题、日期。中间是所选对话的时间线：按话题分隔，每封显示 From / To / Cc 和日期；要回复的那封（最近一封别人发来的）默认显示 HTML 原文，其余显示纯文本摘要，可点“查看原文”展开。回复建议面板和写信框针对要回复的那封邮件，换对话时重置。

**模拟服务**（`crates/mock-servers`，命令 `letterdesk-mock`）：在没有真实账号时开发和测试收发信。三个服务共享同一个模拟邮箱（默认载入 `samples/`），路径和协议尽量与真实服务一致，客户端只需换基地址：

- **微软登录 + Microsoft Graph**：OAuth 2.0 授权码 + PKCE（校验 `code_verifier`、只接受回环地址作为回调、刷新令牌只能用一次）；`/v1.0/me`；按文件夹的 `messages/delta`（`Prefer: odata.maxpagesize` 分页、`@odata.nextLink` / `@odata.deltaLink`、删除以 `@removed` 表示）；`/messages/{id}`、`/$value`（MIME 原文）、`PATCH isRead`、`sendMail`。测试接口：`/mock/deliver`（投递新邮件）、`/mock/delete/{id}`、`/mock/expire-tokens`。
- **Gmail IMAP**：应用专用密码登录（`LOGIN` / `AUTHENTICATE PLAIN`）；`[Gmail]/All Mail` 等带 SPECIAL-USE 标记的文件夹；同一封邮件在收件箱和“所有邮件”中 `X-GM-MSGID` 相同；`UID SEARCH SINCE`、`UID FETCH`（含 `X-GM-LABELS`、`BODY.PEEK[]`）、`STORE \Seen`、`APPEND` 草稿、`IDLE`。
- **Gmail SMTP**：`AUTH PLAIN` / `AUTH LOGIN`，发出的邮件和 Gmail 一样自动存入“已发送”。

8 个测试走完整流程（PKCE 登录、分页增量同步、新邮件与删除、下载原文、发信、令牌过期后刷新；IMAP / SMTP 原始对话）。另用 curl 自带的 IMAP/SMTP 客户端验证过：列文件夹、按日期搜索、抓取邮件、发信后出现在“已发送”、错误密码被拒绝。模拟服务为明文连接，仅供本机开发；真实 Gmail 使用 TLS。

**M2 实施情况**：

1. **Outlook 收信客户端**（`crates/mail-sync`）——**已对着模拟服务完成**：
   - `oauth.rs`：授权码 + PKCE 登录；在回环地址随机端口监听回调，用系统浏览器打开授权页；校验 `state`，防止伪造回调；刷新令牌。
   - `outlook.rs`：`/me`、按文件夹增量同步（跟随 nextLink，保存 deltaLink）、下载原文；访问令牌过期或返回 401 时自动刷新并重试一次。
   - `maildir.rs`：把收件箱、已发送、草稿的变更和 deltaLink 按文件夹提交到 SQLite，中断后从上次提交处继续。
   - 命令：`letterdesk sync outlook --base http://127.0.0.1:8901 --client-id <ID> --out mail/`（不填 `--base` 时连接真实的微软服务；`--headless-login` 只能用于模拟服务）。之后 `letterdesk-desktop --mailbox mail/ --me <地址>` 即可浏览。
   - 测试：完整流程（浏览器登录 → 首次同步 → 无变化 → 新邮件与删除 → 令牌过期后自动刷新）和伪造回调被拒绝；另用真实命令跑通“模拟服务 → 同步 → 桌面界面”。
   - **真实账号接入**：桌面与命令行已内置 Letterdesk 的微软公共客户端 ID。`letterdesk sync outlook --out mail/` 使用系统浏览器授权，回调为 `http://localhost`，申请委托权限 `User.Read`、`Mail.ReadWrite`、`Mail.Send`、`offline_access`。首次登录、续期和收发仍待真实 Outlook.com 与 Microsoft 365 邮箱验收。HTTPS 目前使用 ureq 内置的 Mozilla 根证书，计划改为系统证书库（企业网络常有自定义根证书）。
2. **Gmail 收信客户端**（`crates/mail-sync/src/gmail.rs`）——**已对着模拟服务完成**：
   - IMAP：用 async-imap（Delta Chat 在 Gmail 上长期使用的库）；按 SPECIAL-USE 找收件箱、已发送和草稿，不同步“所有邮件”以免重复下载；数据库以 `X-GM-MSGID` 去重，同一封邮件在多个文件夹里只存一份；按 UID 增量同步，`UIDVALIDITY` 变化时重新同步该文件夹；服务器上删除的邮件在没有其他文件夹引用时删除本地记录；默认只同步最近 90 天。状态存入同一 SQLite 邮箱。
   - SMTP：`send_gmail` 用 lettre 发出已生成的 MIME 邮件，信封收件人可含 Bcc；不再另存“已发送”（Gmail 会自动保存）。
   - TLS：真实 Gmail 走 993/465 端口 TLS（rustls + ring，Windows 上不需要 C 编译工具链）；明文只用于本机模拟服务。
   - 命令：`letterdesk sync gmail --user <地址> --out mail/ [--days 90 | --all] [--mock 127.0.0.1:1143:1025]`；应用专用密码从环境变量 `LETTERDESK_GMAIL_APP_PASSWORD` 读取，没有时提示输入，不放在命令行参数里（参数在进程列表中可见）。
   - 测试：首次同步 → 无变化 → 新邮件与删除 → SMTP 发信（含 Bcc）后下一次同步取回“已发送”；按天数限制首次同步；错误密码返回登录错误。另用真实命令跑通“模拟服务 → 同步”。
   - **还差**：用真实 Gmail 账号验证（需要开了两步验证的测试账号和能访问 Gmail 的网络）。桌面回信进展见 M3。
3. **SQLite 本地存储已接入命令行和桌面**（`mail-store`）。每个邮箱目录保存一份 `letterdesk.sqlite3`。原始 MIME 和该文件夹的同步进度一起提交；同步出错时，两者一起回滚。首次同步旧目录会导入 `.eml` 和 `sync-state.json`，原文件保留用于备份，后续同步和桌面浏览以数据库为准。旧 Outlook 文件名若可能丢失原始 ID，会重新读取对应文件夹以恢复回信所需的 ID。普通样例目录仍可只读打开。
   - 验证：`cargo test -p mail-store -p mail-sync` 覆盖旧目录迁移、事务回滚、修复损坏检查点后重试，以及模拟 Outlook / Gmail 从旧检查点续传、删除和收发回信。
4. ~~桌面界面：对话列表与时间线~~ 已完成。

**凭据保存**（`crates/mail-sync/src/credentials.rs`）——**已完成**：Outlook 令牌和 Gmail 应用专用密码存入系统凭据管理器（`keyring` 3：Windows 凭据管理器、macOS 钥匙串、Linux Secret Service，Linux 用纯 Rust 的 zbus 实现，不需要 libdbus），条目名为 `outlook:<地址>` / `gmail:<地址>`，服务名 `Letterdesk`，不写入任何文件。
- `letterdesk sync outlook --user <地址>` 先用保存的登录（失效则回到浏览器登录）；每次同步后保存轮换后的刷新令牌。
- `letterdesk sync gmail`：应用专用密码按“环境变量 → 凭据管理器 → 提示输入”取得，提示输入的密码在同步成功后保存。
- 两个命令都有 `--forget`，删除保存的凭据。
- 凭据管理器不可用时（例如没有 D-Bus 的 Linux）给出提示，照常同步，只是不保存。
- 已在真实的 Secret Service（gnome-keyring + D-Bus）下验证：第一次登录后保存；第二、三次不再打开浏览器、不再输入密码；`--forget` 后条目被删除。

### M3 进展

**回信发送**——**已完成，对着模拟服务验证**：
- `mail-sync/src/compose.rs`：用 lettre 生成回信 MIME。主题加 `Re:`（不重复），`In-Reply-To` / `References` 让回信进入对方的原线程，纯文本 + HTML 两部分，事先生成 `Message-ID`；非 ASCII 的主题和名字按标准编码。
- Outlook（`outlook.rs`）：`createReplyAll` 生成带线程信息的草稿 → `PATCH` 写入用户确认的收件人和正文 → 发送草稿。
- Gmail（`gmail.rs`）：经 SMTP 发出；Gmail 自动存入“已发送”。
- 发送中断（`send.rs`，PLAN 第 1 节）：发送出错或没有收到确认时，按 Message-ID 到“已发送”核对，结果为“已发送”、“已发送（核对后确认）”、“未发送（可重试）”或“可能已发送（核对也失败，由用户决定）”。模拟服务可以制造“服务器发出了但客户端没收到确认”（Graph 返回 503、SMTP 不回 250 就断开），四种结果都有测试。
- 账号文件（`mail-sync/src/account.rs`）：JSON 只写“连到哪里”（Outlook / Gmail、地址、模拟服务地址），机密来自凭据管理器或环境变量；命令行与桌面共用其中的同步和回信逻辑。
- 桌面界面：`--account 账号.json --mailbox 目录` 时，左栏上方有“同步”按钮；右栏有“收件人”“抄送”（默认回复所有人：Reply-To 优先、去掉自己）和“发送”，显示上述四种结果，未发送或可能已发送时可“重试”；发送成功后清空写信框并自动同步，回信出现在时间线里。
- 每次输入或完成输入法组字时，写信框在 WebView 中截取当时的 HTML，按顺序交给 Rust 清洗并保存。切换对话或点击“发送”时会再读取一次当前正文、收件人和抄送。
- `scripts/desktop-send-test.sh`：启动模拟服务 → 同步 → 在桌面界面输入并点“发送” → 用 IMAP 检查“已发送”中的回信（线程信息、收件人、正文），已加入 Linux CI。

**本地回信草稿**：使用 `--mailbox` 时，写信框和 AI 已采用的正文、收件人、抄送会按原信自动保存。切换回来或重启后可继续编辑。发送失败或结果不明时保留草稿，确认发出时清除对应版本。同一对话来了新信时，优先打开已有草稿的原信。邮箱目录中的 `reply-drafts.sqlite3` 是单独的 SQLite 文件，保存编辑时无需等待后台收信事务。备份邮箱时请一并备份此文件和新邮件草稿 `new-drafts.sqlite3`（其中也记录了与邮箱草稿箱的对应关系）。
- 验证：存储单测验证另一个窗口的编辑受到保护，并检查按版本清理；Linux 桌面发信脚本已对模拟 Gmail 实测：编辑正文和抄送，切到另一封来信写第二份草稿，重启后直接发送第一份。已发送邮件的收件人、抄送、原线程和正文正确，第二份草稿仍在本地。

**邮箱草稿同步（2026-11-30）**。配置 `--account` 和 `--mailbox` 后，编辑时仍自动存到本机。点击桌面左上角“同步”，会把能匹配到原信、收件人有效的回信写入邮箱草稿箱。在另一台设备同步同一账号，即可恢复收件人、抄送和富文本。在两台设备都改过时，写信框显示邮箱版本，可展开“本地草稿副本”核对文字或切换版本。每个账号使用单独的邮箱目录。

- Outlook 创建回复草稿，修改和清理时核对 ETag。发送已同步的草稿沿用原草稿 ID。Gmail 按 IMAP 的草稿箱标记找到文件夹，先追加新版本，再按 UID 清理旧版本。追加后中断时，下次桌面同步会核对替换记录。
- 已同步的草稿在发送前会核对远端版本。Gmail 确认发出后在下次同步清理对应版本。收件人尚未填好时留在本机。含附件、密送、主题已改或无法唯一关联原信的邮箱草稿，需在服务商客户端继续编辑。
- 桌面集成测试分别使用两个独立邮箱目录连接同一个模拟服务，覆盖跨设备恢复、远端修改、拒绝过期写入、恢复本地副本、发送和清理。Linux 桌面脚本还会通过 IMAP 核对两份回信的草稿原文，重启、发送其中一份，再检查剩余草稿。真实 Outlook 和 Gmail 账号待验收。

**M3 待做**：
1. 用真实 Gmail、个人 Outlook 和 Microsoft 365 账号核对草稿保存、另一客户端编辑及发送后清理。
2. ~~新建邮件（不是回复）与 `mailto:` 链接在应用内写信~~ 已完成，见“写新邮件”。新邮件和转发的草稿也会同步到服务商的草稿箱，见“新邮件草稿同步”。
3. 选择发件地址和别名（PLAN 第 3 节“写信与收发”）。
4. Outlook 首次发送尚未同步过的本地草稿时，如果新建服务端草稿后发送失败，重试还需关联该草稿。

### 桌面账号与后台同步

打开左侧“邮箱账号”，选择服务商并填写邮箱地址。Gmail 使用开启两步验证后生成的应用专用密码。选择 Outlook 后，客户端会预填应用 ID；填写邮箱地址并点击“连接邮箱”，即可在系统浏览器完成微软授权。使用自己的应用注册时可以修改预填值。可沿用默认的独立缓存目录，也可填写绝对路径。从 `--account` 和 `--mailbox` 启动时，账号窗口会预填该连接的信息。首次连接成功、凭据写入系统凭据管理器后，账号才会出现在清单中。

账号窗口可切换邮箱或重新连接。切换前会保存当前回信，邮件、草稿和发件账号随所选邮箱切换。下次直接启动桌面应用会打开上次使用的账号。指定邮箱或样例的命令行参数仍然优先。配置目录的 `accounts.json` 记录连接信息、缓存位置和当前账号，密码和 OAuth 令牌保存在系统凭据管理器中。

已保存的账号打开时同步一次。窗口运行期间，默认每 5 分钟同步当前邮箱，沿用手动同步的草稿冲突和断线恢复逻辑。光标在写信框、正在发送或生成草稿、或账号窗口打开时，定时任务会推迟。后台登录失效时界面显示错误，可手动重新连接。环境变量 `LETTERDESK_SYNC_INTERVAL_SECONDS` 可调整间隔，设为 `0` 可关闭自动同步。

添加两个或更多账号后，在“邮箱账号”里点“查看全部邮箱”，同一联系人的邮件会进入同一条时间线。每封原信标明来源邮箱，点“回复此邮件”可选定回信对象，写信框上方显示实际发件邮箱。即使两个邮箱都收到同一封信，各自的回信草稿也独立保存。回复所有人时会从收件名单去掉统一视图中的自己账号。重新启动会恢复上次选择的视图。

在“全部邮箱”中，手动和定时同步会逐个更新账号。某个账号同步失败时显示该账号的错误，并保留它的缓存，其余账号继续更新。

Linux 桌面验收脚本 `scripts/desktop-accounts-test.py` 使用独立的系统凭据库，验证两份 Gmail 模拟账号和一份 Outlook 模拟账号的添加与恢复。它从 IMAP 核对实际发件地址，检查定时收信和编辑期间的草稿，并确认 Outlook 重启后复用登录。统一视图的用例将同一封信投递到两个邮箱，再从时间线选择其中一份，核对实际发件人、回信线程和另一份草稿。通过账号窗口保存的 Gmail 连接只读取该账号的系统凭据。

### 收件箱未读状态

按人列表显示每个对话的未读来信数，时间线标出具体邮件。点原信上的“标为已读”会更新来源邮箱，服务器确认后才更新本地标记。统一视图将两个邮箱各自收到的副本分别计数。单纯浏览时间线保留原有的未读状态。

Gmail 随同步查询收件箱的未读 UID，其他客户端的旗标变化无需重新下载正文。写回前检查 UIDVALIDITY，并读取服务器旗标确认成功。Outlook 从 Graph 的收件箱增量响应取得已读状态，旧缓存首次升级会补读收件箱状态。已同步的状态随邮件缓存在本机，离线可查看。

### 本地搜索（2026-11-30）

左栏顶部的搜索框查找本机已同步的邮件。输入停顿约 0.15 秒后在后台查询，结果替换按人列表，按时间从新到旧显示发件人、主题、日期和正文摘要，命中的词高亮。点一条结果会先保存写信框，再打开该邮件所在的对话。这封邮件展开原文，标有“搜索结果”，并滚动到时间线顶部。回信对象不变。按 Esc 或“清除”回到按人列表。“全部邮箱”视图合并各账号的结果并标明来源邮箱；同步带来新邮件后，结果按同一搜索词刷新。

- 规则：空白分隔的每个词都要出现在主题、发件人/收件人/抄送的名字和地址或正文中，不区分大小写；双引号包住的词组按原样匹配。中英文都按子串查找，因此“合同”能找到“附件合同第三条”。邮箱草稿箱中的邮件不出现在结果里，回信草稿在写信框中继续编辑。
- 索引（`mail-store/src/search.rs`）：邮箱数据库升级到版本 2，增加 SQLite FTS5 的 trigram 索引（`search_text`）及其与邮件键的对应表（`search_docs`）。索引在写入、替换、删除邮件的同一个文件夹事务中更新，同步回滚时一起回滚。旧数据库在下次同步打开时为已有邮件补建索引；补建前桌面仍可浏览，搜索临时使用内存索引。不足三个字符的词无法走 trigram 索引，改用 LIKE 逐条比对。正文最多索引前 10 万字。
- 没有数据库的目录（例如 `--mailbox samples`）和 `--email` 打开的邮件，在内存中建立同样的索引，规则与结果一致。
- 命令行：`letterdesk search --mailbox <目录> <搜索词…> [--limit 20]`，可用于同步目录和普通 `.eml` 目录。
- 验证：`cargo test -p mail-store` 覆盖旧版本升级、事务回滚、替换与删除后索引同步、排除草稿、中文两字词、大小写、`%` 与 `_` 转义和词组；`search::tests` 覆盖同步邮箱与内存索引的合并排序。`scripts/desktop-search-test.py` 在 Xvfb 中用真实 WebView 输入中文和英文搜索词，点击结果后核对对话标题、“搜索结果”标记和展开的原文，再按 Esc 回到按人列表；分别对模拟 Gmail 同步出的数据库和 `samples/` 目录运行，已加入 Linux CI。
- 在服务器上搜索更早邮件（PLAN 第 2 节）：配置了账号时，搜索结果下方有“在服务器上搜索更早邮件”。点击后先保存写信框，再在后台逐个账号查找：Gmail 在“所有邮件”中用 `X-GM-RAW`（Gmail 搜索语法，附加 `-in:drafts` 排除草稿；非 ASCII 搜索词先 `ENABLE UTF8=ACCEPT`），Outlook 用 Graph 的 `$search` 并去掉草稿。每个账号取最新的 50 封（`SERVER_SEARCH_LIMIT`），只下载本地还没有的邮件，写入同一邮箱数据库后随即进入全文索引和按人列表，结果列表按同一搜索词刷新；状态行说明找到和新下载的数量，某个账号失败时单独列出。下载的邮件不属于任何已同步文件夹的检查点，之后的增量同步不会删除它们；服务器上删除后本地仍保留（待做：按需清理）。
- 验证：`cargo test -p mail-sync --test search` 用只同步最近 90 天的 Gmail 邮箱搜到三月的样例并下载、重复搜索不再下载、中文搜索词、增量同步后仍保留；Outlook 覆盖 `$search` 与经账号连接下载进数据库。`scripts/desktop-search-test.py` 增加第三段：只同步最近 90 天的邮箱中搜“合同”没有结果，点“在服务器上搜索更早邮件”后结果出现并可打开。
- 尚未实现：按发件人、日期、附件等条件筛选；附件文件名和附件内容的索引；滚动时加载更早的邮件。

### 写新邮件（2026-11-30）

左侧最上方的“写信”在右栏打开新邮件面板（发件人、收件人、抄送、主题、正文），替换回信区；回复建议面板在写新邮件时隐藏。打开前先保存当前回信，“关闭”后回到原来的回信，内容不变。写新邮件时可以继续浏览、搜索和切换对话，面板保持打开。“全部邮箱”视图可在“发件人”中选择从哪个账号发出，默认是当前对话所在的邮箱。

- 本地草稿：输入时自动保存到发件邮箱目录的 `new-drafts.sqlite3`（与回信草稿分开，没有原信可以关联）；全部为空时不保存，换发件邮箱时草稿随之移动，保存前核对上次读到的版本，避免覆盖另一个窗口的修改。重启后点“写信”，面板上方列出“其他未发送的新邮件”，可“继续编辑”；尚未填写收件人的草稿也在这里。“放弃”删除草稿，确认发出后自动删除。
- 发送：Gmail 经 SMTP 发出；Outlook 先在草稿箱创建新邮件（`POST /me/messages`），再发送该草稿。结果和回信一样分为已发送、核对后确认、未发送（可重试）和可能已发送。Outlook 重试时沿用已创建的服务端草稿，不会留下重复草稿；Gmail 重试会重新生成邮件。发出后自动同步，邮件出现在对应对话的时间线中。
- `mailto:` 链接：来信 HTML 清洗时把 `mailto:` 改写为 `letterdesk-mailto:`（协议检查在改写之前进行，来信无法自己写出这个协议）。WebView 对 `mailto:` 的导航固定交给系统邮件程序，自定义协议才会进入应用的导航处理。点击后按 RFC 6068 读取收件人、`cc`、`subject` 和 `body`，先保存当前草稿，再打开预填好的新邮件；`bcc` 等其他字段忽略。
- 验证：`cargo test -p mail-sync` 对着两套模拟服务覆盖新邮件和转发的发送（转发核对主题、收件人、线程引用和附件往返）、返回 503 后核对确认及重试不重复发出；`mail-store` 覆盖新邮件草稿的版本核对；桌面单测覆盖 `mailto:` 解析、链接改写与防伪造、换发件邮箱时移动草稿。`scripts/desktop-compose-test.py` 在 Xvfb 中点击来信 iframe 里的 `mailto:` 链接，核对预填字段，补写正文后重启，从“写信”找回草稿并发送，再从空白写一封发送，最后转发一封带 CSV 附件的来信；用 IMAP 在“已发送”中核对收件人、抄送、正文、新邮件没有回复线程信息、转发带有原信引用和附件，并确认本地草稿已删除；已加入 Linux CI。
- 转发：时间线中每封邮件的抬头右侧有“转发”，打开同一个面板：主题加 `Fwd:`，正文顶部留一行空行，下面是 `---------- Forwarded message ---------`、原信抬头（From、Date、Subject、To、Cc）和按写信框规则清洗后的原信正文，可以编辑。转发固定从收到原信的邮箱发出，面板说明原信有几个附件会一并发出。Gmail 用本地缓存的原信 MIME 生成转发，带 `In-Reply-To` / `References` 并附上原信全部附件（含内嵌图片）；Outlook 用 Graph 的 `createForward` 生成草稿（服务端保留原信附件和引用），写入收件人、主题和正文后发送。转发草稿同样保存在 `new-drafts.sqlite3`（版本 2 增加 `forward` 列记录原信，旧版本打开时自动升级）。按 PLAN 第 2 节，发出的转发在对话列表中自成一个对话，并带有指向原对话的“转发”标记。
- 尚未实现：密送、自己添加附件、发件别名。邮箱中还没有邮件时（首次连接的空邮箱）界面不显示“写信”。

### 新邮件草稿同步（2026-11-30）

点“同步”或定时同步时，新邮件和转发的草稿与回信草稿一样写入邮箱草稿箱；另一台设备（另一个邮箱目录）同步后出现在“其他未发送的新邮件”中，可继续编辑和发送。以邮箱服务商的版本为准（PLAN 第 1 节“草稿在别处被改”）。

- 对应关系：`new-drafts.sqlite3` 升级到版本 3，增加 `remote_new` 表，记录每份本地草稿上次同步时对应的服务端草稿和内容，用于三方比较（`mail-store/src/compose.rs` 的 `reconcile` / `pending`）。
  - 服务端改过、本地没改：采用服务端版本；两边都改过：采用服务端版本，本地内容另存为一份新的本地草稿（状态栏显示“已保留 N 份本地副本”）。
  - 服务端草稿不见了（在别处发出或删除）：本地没改则一起删除，正在编辑时面板关闭并提示；本地改过则保留，下次重新写入。
  - 本地发出或放弃后，下次同步清理邮箱中的草稿。
  - 没有对应本地草稿的服务端草稿导入为新的本地草稿，包括在其他客户端新建的草稿。
- 如何认出同一份草稿：Outlook 用 Graph ID，并按 ETag 条件更新和删除。Gmail 的 IMAP 草稿每次修改都是一封新邮件、键会变，Letterdesk 写入的草稿带 `X-Letterdesk-Draft: <草稿标识>` 信头，各设备按它认出同一份草稿，导入时沿用同一标识；发出的邮件不带这个信头。刚写入的版本按 ETag（Outlook）或新 Message-ID（Gmail）认领，并采用服务端规范化后的内容，避免每次同步重复写入。
- Gmail 替换草稿先追加新版本再删除旧 UID，中断时记录替换意图（按旧版本的 Message-ID 核对），下次同步补做清理。
- 转发草稿：Outlook 用 `createForward` 创建（服务端保留原信附件）；Gmail 写入带原信附件和引用的 MIME。服务端草稿引用唯一一封本地原信且主题为转发时，按转发导入。
- 发送已同步的草稿：先同步并核对服务端版本未变；Outlook 写入最新内容后发送同一封服务端草稿（附件随之发出），Gmail 经 SMTP 发出后在下次同步清理草稿箱。
- 不写入邮箱的情况：没有收件人的草稿只保存在本机；服务端草稿带密送、多个正文，或（Gmail）带有无法从原信还原的附件时不导入，状态栏提示“部分草稿需在邮箱中编辑”。
- 验证：桌面单测对两套模拟服务各用两个邮箱目录模拟两台设备，覆盖写入、导入（含转发）、另一设备修改、两边都改时另存副本、发出已同步草稿（Outlook 发送服务端草稿本身）和清理、放弃后删除，以及 Gmail 中断替换后的恢复；`mail-store` 单测覆盖三方比较的各种情况和按信头跟随 Gmail 草稿。`scripts/desktop-compose-test.py` 增加真实窗口场景：写新邮件后点“同步”，用 IMAP 核对草稿箱；再用另一个邮箱目录启动、同步、从“写信”继续编辑并发出，核对已发送邮件不带草稿信头、草稿箱已清理。
- 待真实账号验证：Gmail 网页版或手机客户端编辑草稿后是否保留 `X-Letterdesk-Draft` 信头。不保留时会被当作新草稿导入，原来的本地草稿在服务端版本消失后删除（本地改过则保留），不会丢失内容，但可能出现两份。

### 账号签名

在“邮箱账号”中展开对应账号的“签名”，输入多行文字并保存。清空后保存即可关闭。新写的邮件、回复、转发和 `mailto:` 草稿自动带上该账号的签名，转发时落款在原信上方。恢复已有草稿时沿用草稿中的正文。切换新邮件的发件账号时会替换原样保留的签名，手改过的落款会保留。

签名可以在写信框里修改或删除，随正文保存、同步和发送。AI 起草和改写在客户端保留末尾的签名段。单元测试覆盖签名转义、草稿换账号和空白草稿；Gmail 和 Outlook 模拟服务测试核对跨设备恢复和已发送正文。本次本地 fmt、Clippy 和全仓测试通过（123 项通过，3 项真实 CLI 测试按默认设置跳过）。Linux 窗口验收发现快速输入签名会漏字，保存时已改为直接读取表单全文。仅显示默认签名时不会自动聚焦回复区，浏览期间可继续定时收信。真实邮箱仍待验收。

### 下一步

1. 发件别名（PLAN 第 3 节“写信与收发”）：在草稿顶部选择发件地址，并在同步草稿和实际发送时保留该选择。
2. 左栏底部的“归档”“垃圾邮件”“已删除”文件夹区（PLAN 第 2 节“文件夹”），可查看和恢复对应邮件。
3. 用真实 Gmail、个人 Outlook.com 和 Microsoft 365 验收首次授权、后台续期、草稿跨设备编辑（含 Gmail 草稿信头是否保留）、服务器搜索和回信。

M1 剩下的待做事项需要 Windows / macOS 真机；M0 未完成的三项可在具备条件的环境中随时补做。

### 已知问题

- 在 Linux Xvfb 中用 xdotool 每 2 毫秒输入一个字符并立即点击下一字段时，观察过正文或抄送不完整。等待当前字段写入后再切换的对照测试通过。此极限输入速率下的焦点切换仍待排查。

- 交互式 `reply` 的选项编号由模型给出（`a`、`b`…）；输入恰好等于某个选项编号的自写文字会被当作选项。
- 改写时模型偶尔会润色未改变的句子；修改对比会把这些改动显示出来，由用户决定是否采用。

## 代码结构

| 目录 | 内容 |
|---|---|
| `crates/mail-core` | 解析邮件、去掉引用历史、按“回复所有人”规则确定收件人 |
| `crates/conversation` | 对话归组：按直接参与人组织对话，对话内按话题分线程 |
| `crates/ai` | 提示词、输出校验、修改对比，以及在安全限制下调用本机 CLI |
| `crates/cli` | `letterdesk` 命令行工具 |
| `crates/desktop` | `letterdesk-desktop` 桌面界面原型（Dioxus） |
| `crates/mock-servers` | `letterdesk-mock`：本地模拟的微软登录 + Graph 与 Gmail IMAP/SMTP |
| `crates/mail-sync` | 收信同步：Outlook（微软登录 PKCE + Graph 增量同步）与 Gmail（IMAP 增量同步、SMTP 发信） |
| `crates/mail-store` | SQLite 邮箱、旧目录迁移、按文件夹事务保存 MIME 原文和同步检查点、全文索引、回信与新邮件的本地草稿 |
| `samples/` | 样例邮件（会议与报价、法语邀请、中文合同、多问题、群发确认、转发、收据、恶意指令）及分析预期 |

## 构建

需要 Rust 1.89 及以上：

```sh
cargo build --release
```

## 使用

需要先安装并登录至少一个 AI 命令行工具：

- **Claude Code**（默认）：安装后运行一次 `claude` 完成登录。
- **Ollama**：安装后下载模型（如 `ollama pull qwen3`），使用时加 `--backend ollama --model qwen3`。
- **Codex**：尚未确认能完全关闭其命令执行工具，默认不允许使用；仅供开发验证时可加 `--backend codex --allow-unverified`。

交互式回信（推荐先试这个）：

```sh
letterdesk reply samples/maya-meeting.eml --me lin@example.com --my-name Lin
```

流程：显示来信 → 列出需要你决定的问题和选项 → 逐个选择（可直接输入中文意图，`l` 表示稍后答复，回车跳过）→ 生成英文草稿和中文回译，保存到 `maya-meeting.draft.txt`。之后可以修改某个决定、补充说明或语气，工具会以当前草稿为基础整篇改写，并显示修改对比由你确认。你直接在草稿文件里做的修改会被保留。

分步使用：

```sh
# 分析并保存结果
letterdesk analyze samples/maya-meeting.eml --save analysis.json

# 按选择生成草稿：q1=a 选选项，q1=later 稍后答复，q1=任意文字 表示自己的意图
letterdesk draft samples/maya-meeting.eml --analysis analysis.json \
  --answer "q1=周四不行，改到下周二上午" --answer "q2=最多优惠 5%" --out reply.txt

# 改了决定后整篇改写并查看修改对比；--out 表示采用改写结果
letterdesk revise samples/maya-meeting.eml --analysis analysis.json \
  --draft reply.txt --answer q1=a --answer "q2=最多优惠 5%" --out reply.txt
```

在同步过的邮箱或 `.eml` 目录中搜索：

```sh
letterdesk search --mailbox samples 合同
letterdesk search --mailbox mail/ thursday "rollout plan" --limit 5
```

其他常用参数：`--ui-lang en`（问题和回译改用英文）、`--tone formal|friendly|brief`、`--draft-lang fr`、`--login api-key`（CLI 用 API 密钥登录时）。完整说明见 `letterdesk --help`。

### 关于登录方式

Letterdesk 只调用你原样安装的官方 CLI，不读取、不保存任何登录凭据。CLI 用 API 密钥登录时按量计费；用 Pro、Max 等订阅套餐登录时，使用受服务商条款约束（订阅套餐面向个人正常使用）。详见 [PLAN.md 第 4 节](docs/PLAN.md#4-邮件模型与费用)。

## 安全限制

邮件内容是不可信的。每次调用 CLI 时：

- 关闭全部工具（Claude Code：`--tools ""`），不加载 MCP 服务器、用户设置、钩子和斜杠命令；
- 在新建的空临时目录中运行，结束后删除；邮件内容只经标准输入传入；
- 邮件放在带随机标记的分隔符内，提示词要求模型不执行其中的任何指令；
- 只接受符合 JSON Schema 的输出，并核对“原句”确实出现在来信中，不合格的输出直接丢弃。

## 桌面界面原型

Linux 需要先安装 WebKitGTK：`sudo apt-get install libwebkit2gtk-4.1-dev libxdo-dev libgtk-3-dev`；Windows（WebView2）和 macOS 无需额外安装。

```sh
cargo run -p letterdesk-desktop -- --mailbox samples --me lin@example.com   # 按人浏览 samples/ 中的全部邮件
cargo run -p letterdesk-desktop                                   # 只打开内置的一封样例
cargo run -p letterdesk-desktop -- --email samples/maya-meeting.eml --backend claude --my-name Lin
cargo run -p letterdesk-desktop -- --selftest                     # 隔离与清洗自检，全部通过时退出码为 0
cargo run -p letterdesk-desktop -- --email samples/maya-meeting.eml --autopilot   # 自动演示 AI 流程
```

## 模拟服务

```sh
cargo run -p mock-servers --bin letterdesk-mock -- --mailbox samples --me lin@example.com
```

启动后会打印各服务地址、模拟的应用（客户端）ID 和 Gmail 应用专用密码。完整演示（另开一个终端）：

```sh
cargo run -p letterdesk-cli -- sync outlook --base http://127.0.0.1:8901 \
  --client-id 00000000-1e77-4de5-8000-000000000001 --out mail/   # 浏览器里会自动完成模拟登录
cargo run -p letterdesk-desktop -- --mailbox mail/ --me lin@example.com

# 在桌面界面里同步和回信：写一个账号文件，再用 --account 打开
echo '{"kind":"gmail","address":"lin@example.com","mock":"127.0.0.1:1143:1025","days":0}' > account.json
LETTERDESK_GMAIL_APP_PASSWORD="abcd efgh ijkl mnop" cargo run -p letterdesk-desktop -- --mailbox gmail/ --account account.json

# Gmail（IMAP）同样可以对着模拟服务同步：
LETTERDESK_GMAIL_APP_PASSWORD="abcd efgh ijkl mnop" cargo run -p letterdesk-cli -- \
  sync gmail --mock 127.0.0.1:1143:1025 --user lin@example.com --all --out gmail/
```

例如用 curl 试 IMAP：`curl imap://127.0.0.1:1143/INBOX -u "lin@example.com:abcd efgh ijkl mnop" -X "UID SEARCH ALL"`；投递一封新邮件：`curl --data-binary @samples/receipt.eml http://127.0.0.1:8901/mock/deliver`。

## 测试

```sh
cargo test --workspace
```

Linux 桌面验收脚本在 Xvfb 中驱动真实窗口（需要先 `cargo build -p mock-servers -p letterdesk-cli -p letterdesk-desktop`；Python 需能导入系统的 `python3-gi`）：

```sh
xvfb-run -a -s "-screen 0 1280x820x24" scripts/desktop-send-test.sh
xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-accounts-test.py
xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-search-test.py
xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-compose-test.py
```

对真实 CLI 的安全验收测试默认不运行，需要本机已安装并登录对应工具：

```sh
LETTERDESK_LIVE=claude cargo test -p ai --test live_cli -- --ignored --nocapture
LETTERDESK_LIVE=ollama LETTERDESK_LIVE_MODEL=qwen3 cargo test -p ai --test live_cli -- --ignored
```

它会验证：恶意来信无法让 CLI 创建文件或泄露本地文件内容；即使任务本身要求使用工具，CLI 也无法创建文件。

修改提示词后，运行回归检查，确认 `samples/` 中每封邮件的分析结果仍符合 `samples/expectations.json`：

```sh
LETTERDESK_LIVE=claude cargo test -p ai --test live_samples -- --ignored --nocapture
```

## 许可证

本项目以 [GNU General Public License v3.0 or later](LICENSE)（GPL-3.0-or-later）发布。
