# 打了补丁的上游 crate

| crate | 上游版本 | 上游提交 |
| --- | --- | --- |
| `blitz-dom` | 0.3.0-beta.6（crates.io） | DioxusLabs/blitz `1c447cb07a60249eeed942f080e6985224ed61ac`，`packages/blitz-dom` |
| `blitz-paint` | 0.3.0-beta.6（crates.io） | DioxusLabs/blitz，`packages/blitz-paint` |
| `blitz-shell` | 0.3.0-beta.6（crates.io） | DioxusLabs/blitz，`packages/blitz-shell` |
| `blitz-traits` | 0.3.0-beta.6（crates.io） | DioxusLabs/blitz，`packages/blitz-traits` |
| `dioxus-native-dom` | 0.8.0-alpha.4（crates.io） | DioxusLabs/dioxus，`packages/native-dom` |

由根目录 `Cargo.toml` 的 `[patch.crates-io]` 引用，不属于工作区。每个副本第一次提交的是 crates.io 上的原样内容，之后的提交只改动下面列出的地方，可用 `git log -p -- vendor/` 查看。代码中的改动处标有“补丁”或“Patch”。升级 Blitz 或 Dioxus 时先确认上游是否已有同样的修改，有则删掉这里的副本和补丁。

许可：五个 crate 都以 `MIT OR Apache-2.0` 发布，这里按 Apache-2.0 使用，各目录附有 `LICENSE-APACHE`。

## blitz-dom

无障碍树（`src/accessibility.rs`，Dioxus Native 的 AccessKit 树，Windows 上经 UI Automation、Linux 上经 AT-SPI 提供给读屏和桌面验收脚本）：

- 子文档（来信正文、写信区）的节点挂在宿主元素下，节点标识按宿主分区，不与主文档冲突；
- 元素节点带上布局坐标（子文档加上宿主内容框的位置），窗口节点按缩放比例换算成物理像素；
- 文字节点带上每个字符的字节长度，文本框和写信区可以通过 Text 接口读出内容；单行输入框的当前值作为文字节点提供；
- 名称：除 `aria-label` 外，表单控件按 `<label>`（`for` 或外层 `<label>`）取名，按钮、链接、标题、`status` 和 `alert` 等按内容取名，都没有时用 `title`；链接带上地址；
- `<web-view>`（来信正文的宿主元素）报告为 iframe；
- `aria-live`（`polite`、`assertive`、`off`）报告为实时区域，`role="status"` 默认 polite、`role="alert"` 默认 assertive，读屏会朗读其中的变化；
- 带 `disabled` 属性的表单控件报告为不可用（上游只看 `aria-disabled`）；
- 焦点所在的节点不在树中（隐藏，或刚移除尚未失焦）时把焦点报在窗口上。上游这时会让 AccessKit panic，应用随之崩溃；
- 辅助技术请求的操作（`handle_accessibility_action`，由 blitz-shell 调用）：“激活”（Windows 的“调用”、AT-SPI 的 do_action）向控件发出点击，“聚焦”移动焦点，“滚动到可见处”依次滚动外层的滚动容器和视口。按钮、链接、复选框、选项等声明可以激活，可聚焦的元素声明可以聚焦。上游不声明也不执行这些操作，读屏无法激活按钮，也无法把屏幕外的控件滚出来。

键盘和鼠标：

- `src/events/keyboard.rs`：焦点在按钮或链接上按 Enter、在按钮、复选框或单选框上按空格时，像浏览器一样触发点击（上游不处理，只能用鼠标点）。按住 Ctrl、Alt 或 Meta 时不触发，应用的 `onkeydown` 调用了 `prevent_default` 时也不触发；
- `src/events/pointer.rs`：像 Chromium 一样，点击会让落点所在的最近的可聚焦元素（按钮、带 `tabindex` 的元素等）获得焦点，没有时才清除焦点（上游点普通按钮也会清除焦点，之后键盘操作落空）。页面取消了这次按下的 `pointerdown` 或 `mousedown` 时焦点不动（写信区工具栏靠这一点保留编辑区的焦点）；
- `src/events/wheel.rs`：滚轮每格的滚动距离按系统设置计算（Windows 读“一次滚动的行数”，每行 100/3 像素，与 Chromium 相同；其他平台按 3 行），上游固定为很小的值，比 WebView 慢约五倍。`wheel_notch_px` 导出给应用自己绘制的写信区使用；
- `src/scrolling.rs`、`src/events/mod.rs`：滚轮在子文档（来信正文）里已经滚不动时，像浏览器的 iframe 一样交给外层文档继续滚动（上游留了 TODO，滚动停在正文里）；滚动后标记文档有变化，无障碍树随之更新坐标。

表单：

- `src/form.rs`、`src/events/{keyboard,pointer,mod}.rs`：提交表单（点提交按钮，或在只有一个文本框的表单里按 Enter）时先检查 `required` 控件（空着时把焦点移过去，不提交；`novalidate`、`formnovalidate` 跳过检查），再向表单发出可取消的 `submit` 事件，带上表单数据；没有被 `prevent_default` 时才按 `action` 跳转。上游直接跳转，应用的 `onsubmit` 收不到事件；
- `src/mutator.rs`：Dioxus 的 `initial_value` 属性按 `value` 处理（上游忽略它，预先填好的非受控输入框显示为空）；
- `src/node/text.rs`、`src/layout/construct.rs`：`type="password"` 的输入框显示为圆点，真实内容另存，表单数据和 `input` 事件取真实内容；密码框不能复制或剪切（上游明文显示）；
- `src/node/text.rs`、`src/layout/{construct,mod,damage}.rs`：输入框和多行文本框的 `placeholder` 另排一份版式，由 blitz-paint 在内容为空时画出（上游不显示占位文字）。

样式和布局：

- `src/stylo/prefs.rs`：打开 Stylo 的 `text-overflow` 和 `line-clamp` 开关（上游关闭，`text-overflow: ellipsis` 和 `line-clamp` 被当作未知属性丢弃）；
- `src/layout/inline/layout.rs`、`src/util.rs`：`line-clamp: N` 把行内内容的高度截到第 N 行（省略号由 blitz-paint 画）。Stylo 只在 Gecko 下解析 `-webkit-line-clamp`，样式表需同时写标准的 `line-clamp`；
- `assets/default.css`、`src/document.rs`、`src/accessibility.rs`：`inert` 属性像浏览器一样让子树不能点击、不能选中、Tab 和程序都不能把焦点移进去，也不出现在无障碍树里（上游不认识这个属性，弹窗打开时背后的界面仍可操作）；
- `src/document.rs`：`get_client_bounding_rect` 不再减去元素自身的滚动距离。上游把元素自己的滚动也算进去，滚动过的列表报出的位置偏移，应用“滚到哪读到哪”的判断随之出错。

提示：`src/tooltip.rs`（及 `src/document.rs`、`src/resolve.rs`、`src/events/driver.rs`）显示 `title` 提示。指针在带 `title` 的元素（或其中）停留 0.5 秒后出现，离开、按下鼠标或按键、滚动时消失；按下后在同一元素上不再出现，直到指针移到别处。指针在 iframe 内时不显示 iframe 自己的 `title`，与浏览器一致。版式在这里排好，由 blitz-paint 画在最上层。上游不显示 `title`，只有图标的按钮没有任何说明。

其他：`src/resolve.rs` 的调试断言只检查从根可达的布局树。`display: none` 子树里的节点在隐藏期间被移除时，上游断言会让调试版 panic；这些子树在重新显示时才重建布局，发布版不受影响。

## blitz-paint

- `src/text.rs`、`src/render.rs`：`overflow` 不是 `visible` 且 `text-overflow: ellipsis` 时，超出内容框的文字截断后画上“…”（字体里没有这个字时画三个句点）；`line-clamp` 截断的最后一行同样带省略号。上游不画省略号，文字被硬切。目前只处理从左到右的文字；
- `src/render.rs`：输入框为空时用元素文字颜色的 55% 不透明度画出 `placeholder`；`title` 提示画在文档最上层，深色底，放在指针下方（下方放不下时放在上方），不超出窗口；
- `src/render/border.rs`：`outline-offset` 生效，焦点框可以画在控件外面（上游忽略，焦点框贴边甚至被裁掉）；
- `src/render/form_controls.rs`：未选中的复选框边框用中性灰（与 Chromium 一致），选中时的填充仍用 `color`，样式表据此把复选框设为主题色。上游边框也用 `color`，未选中时就是一个彩色方框。

## blitz-shell

`src/application.rs`：收到辅助技术的操作请求时交给 blitz-dom 的 `handle_accessibility_action` 执行，随后派发它产生的事件并重绘（上游留了 TODO，什么也不做）。

## blitz-traits

`src/events.rs`：新增 `submit` 事件（`DomEventKind::Submit`、`DomEventData::Submit(BlitzSubmitEvent)`），见上面的表单补丁。

## dioxus-native-dom

`src/dioxus_document.rs`：把 `submit` 事件交给应用的 `onsubmit`，表单数据转成 `FormData` 的值，`event.get_first(name)` 等照常可用。
