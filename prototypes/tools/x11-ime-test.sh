#!/usr/bin/env bash
# 真实输入法测试（Linux / Xvfb + ibus 拼音，经 XIM 协议）：winit 收到 Ime::Preedit / Ime::Commit，
# 写信框显示组字下划线、上屏中文。结果：out/live/ime-*.png、out/live/ime.log。
set -uo pipefail
cd "$(dirname "$0")/.."
BIN=${BIN:-target/debug/composer-live}
mkdir -p out/live
export DISPLAY=:98 LC_ALL=C.UTF-8 LANG=C.UTF-8
Xvfb :98 -screen 0 1000x900x24 >/dev/null 2>&1 & XV=$!
sleep 1
eval "$(dbus-launch --sh-syntax)"
ibus-daemon --xim --daemonize --replace --panel=disable 2>/dev/null
sleep 3
ibus engine libpinyin; echo "engine: $(ibus engine)"
export XMODIFIERS=@im=ibus
"$BIN" > out/live/ime.log 2>&1 & APP=$!
trap 'kill $APP $XV $DBUS_SESSION_BUS_PID 2>/dev/null; ibus exit 2>/dev/null' EXIT
for _ in $(seq 50); do WID=$(xdotool search --name "Blitz" 2>/dev/null | head -1); [ -n "$WID" ] && break; sleep 0.2; done
sleep 2
xdotool windowmove "$WID" 0 0; xdotool windowfocus --sync "$WID"; sleep 0.5
# 点到 “by Wednesday.” 之后（与脚本测试相同位置），用拼音输入
xdotool mousemove 520 373 click 1; sleep 0.5
xdotool type --delay 120 "xiazhousan"; sleep 0.8
import -window root -crop 672x700+0+0 out/live/ime-1-preedit.png
xdotool key space; sleep 0.8
import -window root -crop 672x700+0+0 out/live/ime-2-commit.png
xdotool type --delay 120 "huifu"; sleep 0.5
xdotool key Return; sleep 0.5   # 回车：按拼音字母原样上屏（ibus-libpinyin 的默认行为）
xdotool key F2; sleep 0.5
echo done
