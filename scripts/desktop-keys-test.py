#!/usr/bin/env python3
"""Linux 桌面验收：邮件界面的键盘快捷键，WebView 和 Native 前端共用。

J / K 切换对话和搜索结果并让焦点跟随，/ 聚焦搜索框，R / F / C 打开回复、转发和新邮件，
正文获得焦点时字母照常输入，Ctrl+数字切换显示的邮箱。需要 Xvfb、xdotool、ImageMagick 和 AT-SPI：
  GSETTINGS_BACKEND=memory xvfb-run -a -s '-screen 0 1600x1000x24' dbus-run-session -- /usr/bin/python3 scripts/desktop-keys-test.py
"""

from contextlib import contextmanager, closing
from pathlib import Path
import json
import os
import re
import sqlite3
import subprocess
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
        wait_for("正文获得焦点时照常输入 c", lambda: re.sub("<[^>]+>", "", draft_html(profile)) == "c")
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
    subprocess.run(
        ["gdbus", "call", "--session", "--dest", "org.a11y.Bus",
         "--object-path", "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set",
         "org.a11y.Status", "IsEnabled", "<true>"],
        check=True, stdout=subprocess.DEVNULL, timeout=10,
    )
    with tempfile.TemporaryDirectory() as work:
        mail_keys(binary, Path(work) / "mail-keys")
        mailbox_keys(binary, Path(work) / "mailbox-keys")
    print("桌面快捷键验收通过")


if __name__ == "__main__":
    main()
