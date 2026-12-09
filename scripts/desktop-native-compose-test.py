#!/usr/bin/env python3
"""在 Xvfb 的 Native 窗口测试写信、草稿恢复和邮箱快捷键。"""

from contextlib import contextmanager, closing
from pathlib import Path
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import time


def wait_for(description, check):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.2)
    raise AssertionError(f"等待超时：{description}")


def xdotool(*args):
    return subprocess.check_output(["xdotool", *args], text=True, timeout=20).strip()


def image_data(window, *args):
    try:
        return subprocess.check_output(
            ["import", "-window", window, *args],
            stderr=subprocess.DEVNULL,
            timeout=3,
        )
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
        return b""


@contextmanager
def desktop(binary, profile, *extra, managed=False):
    args = [] if managed else ["--mailbox", profile / "mail", "--me", "lin@example.test"]
    with (profile / "app.log").open("w+") as log:
        app = subprocess.Popen(
            [binary, *args, "--ui-lang", "en", *extra],
            env=dict(os.environ, LETTERDESK_CONFIG_DIR=str(profile / "config"),
                     LETTERDESK_SYNC_INTERVAL_SECONDS="0"),
            stdout=log,
            stderr=subprocess.STDOUT,
        )
        try:
            window = xdotool("search", "--sync", "--onlyvisible", "--pid", str(app.pid),
                             "--name", "^Parley$").splitlines()[0]
            xdotool("windowfocus", "--sync", window)
            wait_for("绘制窗口",
                     lambda: int(image_data(window, "-format", "%k", "info:") or 0) > 32)
            yield window
            assert app.poll() is None
        except Exception:
            log.seek(0)
            print(log.read())
            raise
        finally:
            app.terminate()
            app.wait(timeout=5)


def draft_html(profile):
    path = profile / "mail/reply-drafts.sqlite3"
    if not path.is_file():
        return ""
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as drafts:
        row = drafts.execute("SELECT html FROM drafts").fetchone()
        return row[0] if row else ""


def paste(mime, data, shortcut="ctrl+v"):
    subprocess.run(
        ["xclip", "-selection", "clipboard", "-target", mime, "-in"],
        input=data, stderr=subprocess.DEVNULL, check=True, timeout=5,
    )
    # X11 的窗口事件循环先向新持有者请求支持的剪贴板类型。
    time.sleep(0.6)
    xdotool("key", shortcut)


def has_image(window):
    return image_data(window, "-depth", "8", "rgb:-").count(bytes.fromhex("138c7b")) >= 500


def clipboard_text(target="UTF8_STRING"):
    result = subprocess.run(
        ["xclip", "-selection", "clipboard", "-target", target, "-o"], capture_output=True, timeout=5,
    )
    return result.stdout.strip() if result.returncode == 0 else b""


def accessibility_names(*, focused=False):
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    Atspi.init()
    while GLib.MainContext.default().iteration(False):
        pass
    names = set()
    pending = [Atspi.get_desktop(0)]
    while pending:
        node = pending.pop()
        if node is not None:
            try:
                if not focused or node.get_state_set().contains(Atspi.StateType.FOCUSED):
                    names.add(node.get_name())
                pending.extend(node.get_child_at_index(i) for i in range(node.get_child_count()))
            except GLib.Error:
                continue
    return names


def mail_keys(binary, profile):
    profile.mkdir()
    mailbox = profile / "mail"
    mailbox.mkdir()
    for day, person, subject in ((8, "Maya", "Shared briefing"), (7, "Dana", "Shared review")):
        (mailbox / f"{day}.eml").write_text(
            f"From: {person} <{person.lower()}@example.test>\nTo: Lin <lin@example.test>\n"
            f"Subject: {subject}\nDate: {day} Apr 2026 10:00:00 +0000\n"
            f"Message-ID: <native-key-{day}@example.test>\n\nThe shared briefing and review are ready."
        )
    with desktop(binary, profile):
        wait_for("初始对话", lambda: "Current message: Shared briefing" in accessibility_names())
        xdotool("key", "j")
        wait_for("J 打开并聚焦下一个对话", lambda: "Open conversation with Dana"
                 in accessibility_names(focused=True))
        xdotool("key", "k")
        wait_for("K 打开上一个对话", lambda: "Current message: Shared briefing" in accessibility_names())
        xdotool("key", "slash")
        wait_for("斜杠聚焦搜索框", lambda: "Search mail on this computer"
                 in accessibility_names(focused=True))
        xdotool("type", "shared")
        wait_for("在搜索框输入时照常检索",
                 lambda: "Search results · 2" in accessibility_names() and "Message body" not in accessibility_names())
        xdotool("key", "Tab", "j")
        wait_for("J 打开并聚焦第一个搜索结果", lambda: "Open message from Maya: Shared briefing"
                 in accessibility_names(focused=True))
        xdotool("key", "j")
        wait_for("J 打开另一个搜索结果", lambda: "Search result: Shared review" in accessibility_names())
        xdotool("key", "r")
        wait_for("R 打开回复", lambda: "Message body" in accessibility_names())
        xdotool("type", "c")
        wait_for("正文获得焦点时照常输入 c", lambda: "<p>c</p>" in draft_html(profile))
    for key in ("f", "c"):
        with desktop(binary, profile):
            wait_for("重开邮箱", lambda: "Main navigation" in accessibility_names())
            xdotool("key", key)
            wait_for(f"{key.upper()} 打开写信区", lambda: {"New message", "Message body"} <= accessibility_names())


def mailbox_keys(binary, profile):
    config = profile / "config"
    config.mkdir(parents=True)
    registry = config / "accounts.json"
    profiles = []
    for name in ("first", "second"):
        directory = profile / name
        directory.mkdir()
        address = f"{name}@example.test"
        profiles.append({"account": {"kind": "gmail", "address": address, "mock": "127.0.0.1:9:9"},
                         "dir": str(directory)})
    registry.write_text(json.dumps({"profiles": profiles}))
    with desktop(binary, profile, managed=True):
        wait_for("显示合并邮箱", lambda: "Showing: All mailboxes" in accessibility_names())
        xdotool("key", "ctrl+2")
        wait_for("Ctrl+2 切换到第二个邮箱",
                 lambda: json.loads(registry.read_text()).get("hidden") == ["gmail-first@example.test"])
        xdotool("key", "ctrl+0")
        wait_for("Ctrl+0 恢复全部邮箱", lambda: json.loads(registry.read_text()).get("hidden") == [])


def main():
    binary = Path(os.environ.get("BIN", "target/debug")) / "letterdesk-desktop"
    check_atspi = "--atspi" in sys.argv
    if check_atspi:
        subprocess.run(
            ["gdbus", "call", "--session", "--dest", "org.a11y.Bus",
             "--object-path", "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set",
             "org.a11y.Status", "IsEnabled", "<true>"],
            check=True, stdout=subprocess.DEVNULL, timeout=10,
        )
    with tempfile.TemporaryDirectory() as work:
        profile = Path(work)
        mailbox = profile / "mail"
        mailbox.mkdir()
        (mailbox / "sample.eml").write_text(
            "From: Maya <maya@example.test>\nTo: Lin <lin@example.test>\n"
            "Subject: Native compose test\nDate: Wed, 1 Apr 2026 10:00:00 +0000\n"
            "Message-ID: <native-compose@example.test>\n\nPencil in a time for your review."
        )
        draft = profile / "draft.txt"
        draft.write_text("Replace this text")
        image = subprocess.check_output(["convert", "-size", "160x70", "xc:#138c7b", "PNG24:-"])
        with desktop(binary, profile, "--draft", draft) as window:
            if check_atspi:
                wait_for("读取写信区和主要按钮的无障碍名称",
                         lambda: {"Message body", "Bold", "Compose", "Send"} <= accessibility_names())
            xdotool("mousemove", "--window", window, "1040", "460", "click", "1",
                    "key", "ctrl+a")
            if check_atspi:
                xdotool("key", "shift+Tab")
                wait_for("Shift+Tab 从正文回到工具栏",
                         lambda: "Clear formatting" in accessibility_names(focused=True))
                xdotool("key", "Tab")
                wait_for("Tab 从工具栏回到正文",
                         lambda: "Message body" in accessibility_names(focused=True))
            paste(
                "text/html",
                b"<html><body><!--StartFragment--><p>Thursday at <strong>3 pm</strong></p>"
                b'<p><a href="https://example.test/schedule">Review the schedule</a></p>'
                b"<script>bad</script><!--EndFragment--></body></html>",
            )
            bold = "Thursday at <b>3 pm</b>"
            wait_for("保存粘贴后的 HTML", lambda: bold in draft_html(profile))
            html = draft_html(profile)
            assert 'href="https://example.test/schedule"' in html
            assert "bad" not in html and "Replace this text" not in html
            xdotool("key", "--delay", "300", "ctrl+Home", "shift+Down", "ctrl+c")
            wait_for("复制 Shift+方向键选中的一行", lambda: clipboard_text() == b"Thursday at 3 pm")
            wait_for("复制选区到 HTML 剪贴板", lambda: bold.encode() in clipboard_text("text/html"))
            xdotool("key", "ctrl+x")
            wait_for("剪切所选段落", lambda: bold not in draft_html(profile) and "Review the schedule" in draft_html(profile))
            xdotool("key", "ctrl+z")
            wait_for("撤销剪切还原格式", lambda: bold in draft_html(profile))
            xdotool("key", "ctrl+End")
            xdotool("key", "Return")
            paste("UTF8_STRING", b"Thanks, Lin", "ctrl+shift+v")
            wait_for("保存纯文本", lambda: "<p>Thanks, Lin</p>" in draft_html(profile))
            xdotool("key", "Return")
            paste("image/png", image)
            wait_for("保存 PNG", lambda: 'src="data:image/png;base64,' in draft_html(profile))
            wait_for("绘制粘贴的图片", lambda: has_image(window))
        with desktop(binary, profile) as window:
            wait_for("应用重启后恢复图片草稿", lambda: has_image(window))
            xdotool("mousemove", "--window", window, "1040", "460", "click", "1",
                    "key", "ctrl+a")
            paste("UTF8_STRING", b"\n".join(f"Item {i}".encode() for i in range(60)))
            wait_for("保存长草稿", lambda: "<p>Item 59</p>" in draft_html(profile))
            xdotool("key", "Return")
            paste("image/png", image)
            wait_for("光标滚动到长草稿末尾", lambda: has_image(window))
            xdotool("click", "--repeat", "39", "4")
            wait_for("鼠标滚轮向上滚动", lambda: not has_image(window))
            xdotool("click", "--repeat", "100", "5")
            wait_for("鼠标滚轮向下滚动", lambda: has_image(window))
        if check_atspi:
            mail_keys(binary, profile / "mail-keys")
            mailbox_keys(binary, profile / "mailbox-keys")


if __name__ == "__main__":
    main()
