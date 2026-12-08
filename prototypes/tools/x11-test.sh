#!/usr/bin/env bash
# 真实窗口测试（Linux / Xvfb）：启动 composer-live 窗口，用 xdotool 发送真实的 X11 键盘、鼠标事件，
# 走 winit → Input → 编辑模型 → Blitz 的完整路径。结果：out/live/x11-*.png 与 out/live/x11.log（含最终 HTML 与每次输入耗时）。
set -euo pipefail
cd "$(dirname "$0")/.."
BIN=${BIN:-target/debug/composer-live}
mkdir -p out/live
Xvfb :99 -screen 0 1000x900x24 >/dev/null 2>&1 &
XV=$!
trap 'kill $APP $XV 2>/dev/null || true' EXIT
export DISPLAY=:99 LC_ALL=C.UTF-8 LANG=C.UTF-8
sleep 1
"$BIN" > out/live/x11.log 2>&1 &
APP=$!
for _ in $(seq 50); do WID=$(xdotool search --name "Blitz" 2>/dev/null | head -1 || true); [ -n "$WID" ] && break; sleep 0.2; done
sleep 1.5
xdotool windowmove "$WID" 0 0; xdotool windowfocus --sync "$WID" || true; sleep 0.5
k() { xdotool key --delay 60 "$@"; sleep 0.15; }
t() { xdotool type --delay 60 "$1"; sleep 0.2; }
# 1. 点在 “Hi Maya,” 右侧 → 光标到行尾；输入英文与中文（直接字符，非输入法）
xdotool mousemove 300 81 click 1; sleep 0.3
t " — 你好 Maya"
# 2. Ctrl+B 后输入，回车分段
k ctrl+b; t " bold"; k ctrl+b; k Return; t "Second line"
# 3. Shift+← 选 4 个字符，Ctrl+I
k shift+Left shift+Left shift+Left shift+Left; k ctrl+i
import -window root -crop 672x700+0+0 out/live/x11-1-typing.png
# 4. 鼠标拖选 “rollout plan” 一带，再点工具栏“下划线”
xdotool mousemove 140 145 mousedown 1 mousemove 180 145 mousemove 240 145 mouseup 1; sleep 0.3
xdotool mousemove 101 36 click 1; sleep 0.3
# 5. 双击选词后直接输入替换；Ctrl+Z 撤销
xdotool mousemove 320 205 click --repeat 2 --delay 80 1; sleep 0.3
t "REPLACED"
import -window root -crop 672x700+0+0 out/live/x11-2-mouse.png
k ctrl+z
# 6. ↓ ↓ End，再退格两次
k Down Down End BackSpace BackSpace
import -window root -crop 672x700+0+0 out/live/x11-3-keys.png
k F12; k F2; sleep 0.5
echo "done"
