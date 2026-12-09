#!/bin/sh
# 在隔离的配置目录中等待首帧，确认 Native 预览能显示样例邮件。
set -eu

work=$(mktemp -d)
pid=
cleanup() {
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    fi
    rm -rf "$work"
}
trap cleanup EXIT

export XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data"
export XDG_CACHE_HOME="$work/cache" LETTERDESK_CONFIG_DIR="$work/config"
binary=${1:-target/debug/letterdesk-desktop}
screenshot=${2:-}
"$binary" --email samples/html-newsletter.eml --ui-lang en >"$work/app.log" 2>&1 &
pid=$!
for _ in $(seq 1 100); do
    if ! kill -0 "$pid" 2>/dev/null; then
        break
    fi
    window=$(xdotool search --onlyvisible --pid "$pid" --name '^Parley$' 2>/dev/null | head -n 1)
    if [ -n "$window" ] && import -window "$window" "$work/frame.png" 2>/dev/null; then
        colors=$(identify -format %k "$work/frame.png")
        if [ "$colors" -gt 32 ]; then
            if [ -n "$screenshot" ]; then
                cp "$work/frame.png" "$screenshot"
            fi
            echo "Native preview rendered a frame ($colors colors)."
            exit 0
        fi
    fi
    sleep 0.1
done

cat "$work/app.log" >&2
echo "Native preview did not render a frame." >&2
exit 1
