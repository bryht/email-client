#!/usr/bin/env python3
"""Linux 桌面验收：在真实 WebView 中输入搜索词，点结果后在时间线打开原信。

先通过模拟 Gmail 把 samples/ 同步成带全文索引的 SQLite 邮箱，再直接打开 samples/ 目录
（没有数据库，使用内存索引），两种邮箱都要能搜到中文和英文。
需要 Xvfb、xdotool、ImageMagick 和 AT-SPI：
  xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-search-test.py
"""
import contextlib
import datetime
import email.utils
import json
import urllib.request
import os
import pathlib
import subprocess
import sys
import tempfile
import time

BIN = pathlib.Path(os.environ.get("BIN", "target/debug")).resolve()
SAMPLES = pathlib.Path(__file__).resolve().parent.parent / "samples"
PASSWORD = "abcd efgh ijkl mnop"
IMAP, SMTP, GRAPH = 21510, 20510, 29510


def wait_for(description, check, timeout=45):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.25)
    raise RuntimeError(f"等待超时：{description}")


def command(*args):
    return subprocess.check_output(args, text=True, stderr=subprocess.DEVNULL).strip()


@contextlib.contextmanager
def process(args, log, env=None):
    with log.open("w") as output:
        proc = subprocess.Popen(args, stdout=output, stderr=output, env=env)
        try:
            yield proc
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def run(root):
    os.environ.update(LETTERDESK_CONFIG_DIR=str(root / "config"), LETTERDESK_SYNC_INTERVAL_SECONDS="0")

    # Native（AccessKit）只在辅助技术总线标为启用时提供无障碍树。
    subprocess.run(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus",
                    "--method", "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>"],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10)
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    from gi.repository import GLib

    def nodes():
        """遍历可访问性树。上一个窗口退出后，它的节点可能短暂残留，读取时跳过。"""
        pending = [Atspi.get_desktop(0)]
        while pending:
            node = pending.pop()
            if node is None:
                continue
            try:
                role, name = node.get_role_name(), node.get_name().strip()
                children = [node.get_child_at_index(i) for i in reversed(range(node.get_child_count()))]
            except GLib.Error:
                continue
            yield node, role, name
            pending.extend(children)

    def find(role, name):
        return [n for n, r, label in nodes() if r in role.split("|") and label == name]

    def control(role, name, timeout=15):
        found = []
        def locate():
            found[:] = find(role, name)
            return bool(found)
        try:
            wait_for(name, locate, timeout)
        except RuntimeError:
            print(sorted({(r, label) for _, r, label in nodes() if label}),
                  file=sys.stderr)
            raise
        return found[0]

    def click_node(node):
        rect = node.get_extents(Atspi.CoordType.SCREEN)
        command("xdotool", "mousemove", str(rect.x + rect.width // 2), str(rect.y + rect.height // 2),
                "click", "1")

    def search(text):
        def focus():
            field = control("entry|text", "Search mail on this computer")
            click_node(field)
            return field.get_state_set().contains(Atspi.StateType.FOCUSED)
        wait_for("搜索框接收焦点", focus)
        command("xdotool", "key", "ctrl+a", "BackSpace")
        if text.isascii():
            command("xdotool", "type", "--delay", "40", text)
        else:
            # xdotool 输入中文要临时改键盘映射，winit 不跟随这种改动。经剪贴板粘贴（中文输入法另有验收）。
            subprocess.run(["xclip", "-selection", "clipboard"], input=text.encode(), check=True, timeout=10)
            time.sleep(0.3)
            command("xdotool", "key", "ctrl+v")

    def press_button(name):
        def enabled():
            node = control("button|push button", name)
            if not node.get_state_set().contains(Atspi.StateType.ENABLED):
                return False
            click_node(node)
            return True
        wait_for(name + "可点击", enabled)

    def open_result(sender, subject, heading):
        click_node(control("button|push button", f"Open message from {sender}: {subject}"))
        # 时间线标题是对话参与人，从结果打开的那封邮件展开原文并带有“搜索结果”标记。
        control("heading", heading)
        found = control("article", f"Search result: {subject}")
        assert found.get_extents(Atspi.CoordType.SCREEN).height > 200, "从结果打开的原信应展开原文"

    @contextlib.contextmanager
    def desktop(*args):
        with process([BIN / "letterdesk-desktop", *args], root / "desktop.log") as app:
            wid = command("timeout", "60", "xdotool", "search", "--sync", "--onlyvisible",
                          "--pid", str(app.pid), "--name", "^Parley$").splitlines()[0]
            # Xvfb 没有窗口管理器：主动给窗口焦点，AccessKit 才报告控件的焦点状态。
            command("xdotool", "windowfocus", "--sync", wid)
            def painted():
                if app.poll() is not None:
                    raise RuntimeError((root / "desktop.log").read_text())
                try:
                    result = subprocess.check_output(
                        ["import", "-window", wid, "-crop", "75x50+0+0", "+repage", "-format", "%k", "info:"],
                        stderr=subprocess.DEVNULL, text=True, timeout=3,
                    )
                except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                    return False
                return int(result) > 12
            try:
                wait_for("窗口首帧", painted, 60)
                yield
            except Exception:
                artifact = os.getenv("ARTIFACT_DIR")
                if artifact:
                    pathlib.Path(artifact).mkdir(parents=True, exist_ok=True)
                    subprocess.run(["import", "-window", wid, str(pathlib.Path(artifact) / "search.png")])
                print((root / "desktop.log").read_text(), file=sys.stderr)
                raise

    def scenario():
        search("合同")
        open_result("王磊", "合同第三条修改意见", "王磊")
        search("thursday PILOT")
        control("button|push button", "Open message from Maya Patel: Pilot rollout plan (HTML)")
        open_result("Maya Patel", "Re: Pilot meeting", "Maya Patel")
        search("no-such-words")
        control("landmark|section", "Search results · 0")
        command("xdotool", "key", "Escape")
        control("button|push button", "Open conversation with 王磊")

    # 长联系人列表：滚轮到底后点选末行，时间线切换，联系人仍在原处。
    contacts = root / "contacts"
    contacts.mkdir()
    for i in range(40):
        (contacts / f"{i}.eml").write_text(
            f"From: Contact {i} <c{i}@example.com>\nTo: lin@example.com\n"
            f"Date: Mon, 01 Jun 2026 12:{i:02}:00 +0000\nMessage-ID: <c{i}@example.com>\n"
            f"Subject: Mail {i}\n\nHello\n")
    with desktop("--mailbox", contacts, "--me", "lin@example.com"):
        def row(i):
            return control("button|push button", f"Open conversation with Contact {i}")

        control("heading", "Contact 39")
        first = row(39).get_extents(Atspi.CoordType.SCREEN)
        command("xdotool", "mousemove", str(first.x + first.width // 2),
                str(first.y + first.height // 2), "click", "--repeat", "90", "--delay", "20", "5")
        last = row(0)
        before = last.get_extents(Atspi.CoordType.SCREEN)
        click_node(last)
        control("heading", "Contact 0")
        wait_for("末行联系人保持原来的滚动位置",
                 lambda: abs(row(0).get_extents(Atspi.CoordType.SCREEN).y - before.y) <= 1, 5)

    mail = root / "mail"
    recent = root / "recent"
    account = root / "account.json"
    account.write_text(json.dumps(dict(kind="gmail", address="lin@example.com",
                                       mock=f"127.0.0.1:{IMAP}:{SMTP}", days=90)))
    env = dict(os.environ, LETTERDESK_GMAIL_APP_PASSWORD=PASSWORD)
    with process([BIN / "letterdesk-mock", "--mailbox", SAMPLES, "--graph-port", str(GRAPH),
                  "--imap-port", str(IMAP), "--smtp-port", str(SMTP)], root / "mock.log"):
        wait_for("模拟邮箱启动", lambda: "IMAP" in (root / "mock.log").read_text())
        subprocess.run([BIN / "letterdesk", "sync", "gmail", "--user", "lin@example.com", "--mock",
                        f"127.0.0.1:{IMAP}:{SMTP}", "--all", "--out", mail], env=env, check=True)
        with desktop("--mailbox", mail, "--me", "lin@example.com"):
            scenario()
        with desktop("--mailbox", SAMPLES, "--me", "lin@example.com"):
            scenario()

        # 只同步最近 90 天：三月的样例不在本地，在服务器上搜索后下载并打开。
        today = email.utils.format_datetime(datetime.datetime.now(datetime.timezone.utc))
        recent_mail = (f"From: Nora <nora@example.com>\r\nTo: lin@example.com\r\nSubject: Today\r\n"
                       f"Date: {today}\r\nMessage-ID: <today@example.com>\r\n\r\nHello")
        with urllib.request.urlopen(f"http://127.0.0.1:{GRAPH}/mock/deliver", recent_mail.encode(),
                                    timeout=3):
            pass
        subprocess.run([BIN / "letterdesk", "sync", "gmail", "--user", "lin@example.com", "--mock",
                        f"127.0.0.1:{IMAP}:{SMTP}", "--days", "90", "--out", recent], env=env, check=True)
        os.environ["LETTERDESK_GMAIL_APP_PASSWORD"] = PASSWORD
        with desktop("--mailbox", recent, "--account", account):
            search("合同")
            control("landmark|section", "Search results · 0")
            press_button("Search older mail on the server")
            control("status bar|status|static|label", "Server search: 合同")
            open_result("王磊", "合同第三条修改意见", "王磊")
            search("合同")
            control("landmark|section", "Search results · 1")


def main():
    with tempfile.TemporaryDirectory() as tmp:
        run(pathlib.Path(tmp))
    print("桌面搜索验收通过")


if __name__ == "__main__":
    main()
