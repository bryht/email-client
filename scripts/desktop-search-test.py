#!/usr/bin/env python3
"""Linux 桌面验收：在真实 WebView 中输入搜索词，点结果后在时间线打开原信。

先通过模拟 Gmail 把 samples/ 同步成带全文索引的 SQLite 邮箱，再直接打开 samples/ 目录
（没有数据库，使用内存索引），两种邮箱都要能搜到中文和英文。
需要 Xvfb、xdotool、ImageMagick 和 AT-SPI：
  xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-search-test.py
"""
import contextlib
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
            field = control("entry|text", "搜索本机邮件")
            click_node(field)
            return field.get_state_set().contains(Atspi.StateType.FOCUSED)
        wait_for("搜索框接收焦点", focus)
        command("xdotool", "key", "ctrl+a", "BackSpace")
        command("xdotool", "type", "--delay", "40", text)

    def open_result(sender, subject, heading):
        click_node(control("button|push button", f"打开 {sender} 的邮件：{subject}"))
        # 时间线标题是对话参与人，从结果打开的那封邮件展开原文并带有“搜索结果”标记。
        control("heading", heading)
        found = control("article", f"搜索结果：{subject}")
        assert found.get_extents(Atspi.CoordType.SCREEN).height > 200, "从结果打开的原信应展开原文"

    @contextlib.contextmanager
    def desktop(*args):
        with process([BIN / "letterdesk-desktop", *args], root / "desktop.log") as app:
            wid = command("timeout", "60", "xdotool", "search", "--sync", "--name", "^Letterdesk$").splitlines()[-1]
            def painted():
                if app.poll() is not None:
                    raise RuntimeError((root / "desktop.log").read_text())
                return int(command("import", "-window", wid, "-crop", "75x50+0+0",
                                   "+repage", "-format", "%k", "info:")) > 12
            wait_for("窗口首帧", painted, 60)
            try:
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
        control("button|push button", "打开 Maya Patel 的邮件：Pilot rollout plan (HTML)")
        open_result("Maya Patel", "Re: Pilot meeting", "Maya Patel")
        search("no-such-words")
        control("landmark", "搜索结果 · 0 封")
        command("xdotool", "key", "Escape")
        control("button|push button", "打开与 王磊 的对话")

    mail = root / "mail"
    with process([BIN / "letterdesk-mock", "--mailbox", SAMPLES, "--graph-port", str(GRAPH),
                  "--imap-port", str(IMAP), "--smtp-port", str(SMTP)], root / "mock.log"):
        wait_for("模拟邮箱启动", lambda: "IMAP" in (root / "mock.log").read_text())
        subprocess.run([BIN / "letterdesk", "sync", "gmail", "--user", "lin@example.com", "--mock",
                        f"127.0.0.1:{IMAP}:{SMTP}", "--all", "--out", mail],
                       env=dict(os.environ, LETTERDESK_GMAIL_APP_PASSWORD=PASSWORD), check=True)
    with desktop("--mailbox", mail, "--me", "lin@example.com"):
        scenario()
    with desktop("--mailbox", SAMPLES, "--me", "lin@example.com"):
        scenario()


def main():
    with tempfile.TemporaryDirectory() as tmp:
        run(pathlib.Path(tmp))
    print("桌面搜索验收通过")


if __name__ == "__main__":
    main()
