#!/usr/bin/env python3
"""Linux 桌面验收：中间邮件列表（时间线）的阅读与选中。

在真实 WebView 中检查：
1. 每封 HTML 邮件默认都按原格式显示；
2. 滚轮停在邮件内部时先滚邮件自己的滚动条，到底后继续滚邮件列表；
3. 点邮件的任何一处（卡片空白处、邮件正文里）都让这封成为当前邮件；只浏览时不展开回信面板；
4. 点列表底部的邮件后，列表停在原处，不跳回顶部；
5. 改为“纯文本”的邮件，点其他邮件后仍保持纯文本。

需要 Xvfb、xdotool 和 AT-SPI：
  xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-timeline-test.py
"""
import contextlib
import os
import pathlib
import subprocess
import sys
import tempfile
import time

BIN = pathlib.Path(os.environ.get("BIN", "target/debug")).resolve()
COUNT = 4
# 时间线右侧卡片之外的空白处（收到的邮件右边留有空隙），在这里滚动只会滚动列表。
# 只浏览时回信面板收起，阅读区占满窗口右侧。
GUTTER_X = 1230
TIMELINE_TOP, TIMELINE_BOTTOM = 90, 800
# 不同版本的 AT-SPI 把按钮的角色叫作 "push button" 或 "button"（CI 上是后者），和其他桌面测试一样两种都认。
BUTTON = "button|push button"
# 切换纯文本的按钮带 aria-pressed，AT-SPI 报作 "toggle button"。
TOGGLE = "toggle button|" + BUTTON


def wait_for(description, check, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if check():
            return
        time.sleep(0.25)
    raise RuntimeError(f"等待超时：{description}")


def command(*args):
    return subprocess.check_output([str(a) for a in args], text=True, stderr=subprocess.DEVNULL).strip()


@contextlib.contextmanager
def process(args, log):
    with log.open("w") as output:
        proc = subprocess.Popen([str(a) for a in args], stdout=output, stderr=output)
        try:
            yield proc
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def write_mailbox(directory):
    """同一个人的四封很长的 HTML 邮件：正文比邮件框高，邮件框里有自己的滚动条。"""
    directory.mkdir()
    for n in range(1, COUNT + 1):
        paragraphs = "".join(
            f"<p>Message {n} · paragraph {i}: the quick brown fox jumps over the lazy dog.</p>"
            for i in range(150))
        (directory / f"m{n}.eml").write_text(
            "From: Maya Patel <maya@example.com>\nTo: Lin Chen <lin@example.com>\n"
            f"Date: Mon, 0{n} Jun 2026 09:00:00 +0000\nMessage-ID: <m{n}@example.com>\n"
            f"Subject: Msg {n}\nContent-Type: text/html; charset=utf-8\n\n"
            f"<h1>MESSAGE {n}</h1>{paragraphs}\n")


def run(root):
    os.environ.update(LETTERDESK_CONFIG_DIR=str(root / "config"), LETTERDESK_SYNC_INTERVAL_SECONDS="0")

    # Native（AccessKit）只在辅助技术总线标为启用时提供无障碍树。
    subprocess.run(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus",
                    "--method", "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>"],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10)
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    def nodes():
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
        wait_for(name, locate, timeout)
        return found[0]

    def rect(node):
        extents = node.get_extents(Atspi.CoordType.SCREEN)
        return extents.x, extents.y, extents.width, extents.height

    def frame(n):
        return control("panel|internal frame", f"Message body: Msg {n}")

    def frame_top(n):
        return rect(frame(n))[1]

    def active():
        """当前邮件的卡片标为“Current message”。"""
        current = {n for n in range(1, COUNT + 1) if find("article", f"Current message: Msg {n}")}
        return current.pop() if len(current) == 1 else None

    def reply_panel():
        return bool(find("heading", "Reply to Maya Patel"))

    def format_toggles():
        """每封邮件工具栏里切换原格式和纯文本的按钮，按从上到下（从新到旧）排列。"""
        names = ("Show plain text", "Show original formatting", "Show new content only")
        found = [(label, node) for node, role, label in nodes() if role in TOGGLE.split("|") and label in names]
        return sorted(found, key=lambda item: rect(item[1])[1])

    def wheel(x, y, ticks, direction):
        """滚轮：direction 5 向下，4 向上。分批滚动，批与批之间停一下，像真人操作。"""
        command("xdotool", "mousemove", x, y)
        while ticks > 0:
            batch = min(ticks, 20)
            command("xdotool", "click", "--repeat", batch, "--delay", 15, direction)
            ticks -= batch
            time.sleep(0.5)

    def click(x, y):
        command("xdotool", "mousemove", x, y, "click", 1)

    def reveal(n):
        """在列表空白处滚动，直到 Msg n 的邮件框在列表里露出至少 200 像素。"""
        for _ in range(40):
            _, top, _, height = rect(frame(n))
            if min(top + height, TIMELINE_BOTTOM) - max(top, TIMELINE_TOP) >= 200:
                return
            wheel(GUTTER_X, 400, 4, 4 if top < TIMELINE_TOP else 5)
        raise AssertionError(f"Msg {n} 滚不进可见范围")

    def visible_middle(n):
        """邮件框露在列表里的那一段的中点；邮件框要在列表里至少露出 100 像素。"""
        _, top, _, height = rect(frame(n))
        low, high = max(top, TIMELINE_TOP), min(top + height, TIMELINE_BOTTOM)
        assert high - low >= 100, f"Msg {n} 的邮件框不在可见范围内：{top}"
        return (low + high) // 2

    def card_blank(n):
        """Msg n 卡片里一定是空白的一处：邮件框左边的卡片内边距（14 像素），与邮件框露出部分的中点同高。
        邮件框上方是一行操作按钮（AI 操作、回复、转发……），点到按钮只会执行按钮的操作。"""
        return rect(frame(n))[0] - 7, visible_middle(n)

    def scenario():
        # 1. 每封邮件（不只是第一封和正在回复的那封）默认都是原格式。
        for n in range(1, COUNT + 1):
            frame(n)
        # 四封长邮件的 iframe 还在加载时可访问性树仍在变动：等它稳定下来，不只读一次。
        try:
            wait_for("最新一封成为当前邮件", lambda: active() == COUNT)
        except RuntimeError:
            raise AssertionError(f"最新一封应是当前邮件，实际是 {active()}")
        assert reply_panel() is False, "只浏览时不应展开回信面板"
        assert all(find(BUTTON, f"Reply to Msg {n}") for n in range(1, COUNT + 1)), "每封邮件都应有“回复”按钮"
        print("通过：每封 HTML 邮件默认按原格式显示，回信面板收起")

        # 2. 滚轮停在邮件内部：先滚邮件自己的滚动条，到底后继续滚邮件列表。
        # 一格滚轮约滚 100 像素，正文约 8000 像素：滚几格还远没到底。
        start = frame_top(COUNT - 1)
        wheel(600, visible_middle(COUNT), 10, 5)
        assert abs(frame_top(COUNT - 1) - start) <= 2, "邮件内部还没滚到底，列表不应该滚动"
        for _ in range(30):
            wheel(600, visible_middle(COUNT), 20, 5)
            if frame_top(COUNT - 1) < start - 100:
                break
        assert frame_top(COUNT - 1) < start - 100, "邮件内部滚到底后，列表没有继续滚动"
        print("通过：邮件内部滚到底后继续滚动邮件列表")

        # 3、4. 列表滚到最底，点最后一封邮件卡片的空白处：它成为当前邮件，列表不跳回顶部。
        wheel(GUTTER_X, 400, 200, 5)
        before = frame_top(1)
        assert before < TIMELINE_BOTTOM - 100, f"列表没有滚到底：{before}"
        click(*card_blank(1))
        wait_for("点击卡片空白处后这封成为当前邮件", lambda: active() == 1)
        time.sleep(1)
        assert abs(frame_top(1) - before) <= 2, f"列表位置变了：{before} → {frame_top(1)}"
        print("通过：点列表底部的邮件，邮件成为当前邮件且列表停在原处")

        # 3. 点邮件正文里面（外层页面收不到点击，只能靠焦点判断）。
        reveal(2)
        before = frame_top(2)
        click(560, visible_middle(2))
        wait_for("点击邮件正文后这封成为当前邮件", lambda: active() == 2)
        time.sleep(1)
        assert abs(frame_top(2) - before) <= 2, f"列表位置变了：{before} → {frame_top(2)}"
        # 再点同一封正文不会有任何变化，换到另一封正文又会切换过去。
        click(560, visible_middle(2))
        time.sleep(0.5)
        assert active() == 2
        reveal(1)
        click(560, visible_middle(1))
        wait_for("从一封正文点到另一封正文", lambda: active() == 1)
        print("通过：点邮件正文同样让这封成为当前邮件")

        # 5. 改成纯文本的邮件，点其他邮件后仍是纯文本。
        assert active() == 1
        toggles = format_toggles()
        assert len(toggles) == COUNT, f"每封邮件都应有切换格式的按钮：{len(toggles)}"
        assert all(name == "Show plain text" for name, _ in toggles), toggles
        assert not reply_panel(), "点选邮件只是浏览，不应展开回信面板"
        reveal(1)
        x, y, w, h = rect(format_toggles()[COUNT - 1][1])  # 时间线最新在上，Msg 1 在最下面
        click(x + w // 2, y + h // 2)
        wait_for("Msg 1 改为纯文本", lambda: not find("panel", "Message body: Msg 1"))
        control(TOGGLE, "Show original formatting")
        reveal(2)
        click(560, visible_middle(2))
        wait_for("点击 Msg 2 后它成为当前邮件", lambda: active() == 2)
        time.sleep(1)
        assert not find("panel", "Message body: Msg 1"), "点击其他邮件后，Msg 1 的纯文本设置丢了"
        assert find(TOGGLE, "Show original formatting"), "Msg 1 应仍可切回原格式"
        print("通过：纯文本设置在点击其他邮件后保留")

    with process([BIN / "letterdesk-desktop", "--mailbox", root / "mail", "--me", "lin@example.com"],
                 root / "desktop.log") as app:
        command("timeout", "60", "xdotool", "search", "--sync", "--name", "^Parley$")
        control("heading", "Maya Patel", 60)
        try:
            scenario()
        except Exception:
            artifact = os.getenv("ARTIFACT_DIR")
            if artifact:
                pathlib.Path(artifact).mkdir(parents=True, exist_ok=True)
                subprocess.run(["import", "-window", "root", str(pathlib.Path(artifact) / "timeline.png")])
            print((root / "desktop.log").read_text(), file=sys.stderr)
            raise


def main():
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        write_mailbox(root / "mail")
        run(root)
    print("桌面邮件列表验收通过")


if __name__ == "__main__":
    main()
