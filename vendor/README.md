# 打了补丁的上游 crate

| crate | 上游版本 | 上游提交 |
| --- | --- | --- |
| `blitz-dom` | 0.3.0-beta.6（crates.io） | DioxusLabs/blitz `1c447cb07a60249eeed942f080e6985224ed61ac`，`packages/blitz-dom` |

由根目录 `Cargo.toml` 的 `[patch.crates-io]` 引用，不属于工作区。第一次提交是 crates.io 上的原样内容，之后的提交只改动下面列出的地方，可用 `git log -p -- vendor/` 查看。升级 Blitz 时先确认上游是否已有同样的修改，有则删掉这里的副本和补丁。

## blitz-dom

`src/accessibility.rs`（Dioxus Native 的 AccessKit 树，Linux 上经 AT-SPI 提供给读屏和桌面验收脚本）：

- 子文档（来信正文、写信区）的节点挂在宿主元素下，节点标识按宿主分区，不与主文档冲突；
- 元素节点带上布局坐标（子文档加上宿主内容框的位置），窗口节点按缩放比例换算成物理像素；
- 文字节点带上每个字符的字节长度，文本框和写信区可以通过 AT-SPI 的 Text 接口读出内容；单行输入框的当前值作为文字节点提供；
- 名称：除 `aria-label` 外，表单控件按 `<label>`（`for` 或外层 `<label>`）取名，按钮、链接、标题等按内容取名；链接带上地址；
- 带 `disabled` 属性的表单控件报告为不可用（上游只看 `aria-disabled`）；
- 焦点所在的节点不在树中（隐藏，或刚移除尚未失焦）时把焦点报在窗口上。上游这时会让 AccessKit panic，应用随之崩溃。

`src/events/keyboard.rs`：焦点在按钮或链接上按 Enter、在按钮、复选框或单选框上按空格时，像浏览器一样触发点击（上游不处理，只能用鼠标点）。按住 Ctrl、Alt 或 Meta 时不触发，应用的 `onkeydown` 调用了 `prevent_default` 时也不触发。
