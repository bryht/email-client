#!/usr/bin/env python3
"""Linux 桌面验收：在日历页新建日程，日期和时间框可以宽松输入、用方向键调整、用月历选日期；
按钮停留片刻显示 title 提示。

连接模拟的 Outlook（日历可写），在“新建日程”弹窗里：
- 开始日期输入两周后的日期，写成 `2027/1/4` 的样子，离开输入框后改成 `2027-01-04`，结束日期随之移动；
- 开始时间输入 `930`，离开后成为 `09:30`，再按 ↑ 变为 `09:45`；
- 点日历按钮打开月历，按 → 再按 Enter，开始日期变为下一天；
- 新建后，日历缓存中的这项日程从那天 09:45（UTC）开始。

再打开一次，模拟服务放慢邮件同步（`/mock/stall-delta`）：同步进行中打开日历、翻到下个月、填写新日程；
同步结束后（邮件视图重建）月份和弹窗中填写的内容仍在，并能照常新建。

需要 Xvfb、xdotool、ImageMagick、gnome-keyring 和 AT-SPI：
  xvfb-run -a -s "-screen 0 1280x820x24" dbus-run-session -- /usr/bin/python3 scripts/desktop-calendar-test.py
"""
import contextlib
import datetime
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time
import urllib.request

BIN = pathlib.Path(os.environ.get("BIN", "target/debug")).resolve()
ADDRESS = "lin@example.com"
GRAPH = 29510


def wait_for(description, check, timeout=20):
    deadline = time.monotonic() + timeout
    error = None
    while time.monotonic() < deadline:
        try:
            if check():
                return
        except Exception as e:  # 界面重建时节点可能刚好失效，稍后重试。
            error = e
        time.sleep(0.25)
    raise RuntimeError(f"等待超时：{description}" + (f"（最后一次读取出错：{error}）" if error else ""))


def command(*args):
    return subprocess.check_output([str(a) for a in args], text=True, stderr=subprocess.DEVNULL).strip()


@contextlib.contextmanager
def process(args, log, env=None):
    with log.open("w") as output:
        proc = subprocess.Popen([str(a) for a in args], stdout=output, stderr=output, env=env)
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
    os.environ.update(XDG_RUNTIME_DIR=str(root / "runtime"), XDG_DATA_HOME=str(root / "data"),
                      PARLEY_CONFIG_DIR=str(root / "config"), TZ="UTC",
                      PARLEY_SYNC_INTERVAL_SECONDS="0")
    (root / "runtime").mkdir(mode=0o700)
    keyring = root / "runtime/keyring"
    keyring.mkdir(mode=0o700)
    os.environ["GNOME_KEYRING_CONTROL"] = str(keyring)
    subprocess.run(["gnome-keyring-daemon", "--unlock", "--components=secrets",
                    "--control-directory", str(keyring)], input=b"parley-test", check=True)
    # 模拟系统浏览器完成本机 PKCE 回调。
    browser = root / "browser.py"
    browser.write_text("#!/usr/bin/python3\nimport sys, urllib.request\n"
                       "urllib.request.urlopen(sys.argv[1], timeout=10).read()\n")
    browser.chmod(0o700)
    os.environ["BROWSER"] = str(browser)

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
        return next((n for n, r, label in nodes() if (role is None or r in role.split("|")) and label == name), None)

    def control(role, name, timeout=20):
        found = []
        def locate():
            node = find(role, name)
            found[:] = [node] if node is not None else []
            return bool(found)
        try:
            wait_for(name, locate, timeout)
        except RuntimeError:
            print([(r, label) for _, r, label in nodes() if r in
                   ("button", "push button", "entry", "dialog", "text", "alert", "table cell")], file=sys.stderr)
            raise
        return found[0]

    def click_node(node):
        try:
            node.scroll_to(Atspi.ScrollType.ANYWHERE)
            time.sleep(0.2)
        except (GLib.Error, AttributeError):
            pass
        rect = node.get_extents(Atspi.CoordType.SCREEN)
        command("xdotool", "mousemove", rect.x + rect.width // 2, rect.y + rect.height // 2, "click", "1")

    def press(name):
        def enabled():
            node = control("button|push button|toggle button", name)
            if not node.get_state_set().contains(Atspi.StateType.ENABLED):
                return False
            click_node(node)
            return True
        wait_for(name + "可点击", enabled, 60)

    def focus_entry(name):
        def focus():
            field = control("entry|text", name)
            click_node(field)
            return field.get_state_set().contains(Atspi.StateType.FOCUSED)
        wait_for(name + "接收焦点", focus)

    def value(name):
        node = find("entry|text", name)
        return None if node is None else Atspi.Text.get_text(node, 0, -1)

    def expect(name, text):
        wait_for(f"{name} = {text}（实际 {value(name)!r}）", lambda: value(name) == text)

    def replace(name, text):
        focus_entry(name)
        command("xdotool", "key", "ctrl+a", "BackSpace")
        command("xdotool", "type", "--delay", "30", text)

    @contextlib.contextmanager
    def desktop(*args):
        with process([BIN / "parley-desktop", *args], root / "desktop.log") as app:
            wid = command("timeout", "60", "xdotool", "search", "--sync", "--name", "^Parley$").splitlines()[-1]
            def painted():
                if app.poll() is not None:
                    raise RuntimeError((root / "desktop.log").read_text())
                return int(command("import", "-window", wid, "-crop", "75x50+0+0",
                                   "+repage", "-format", "%k", "info:")) > 12
            wait_for("邮箱窗口首帧", painted, 60)
            command("xdotool", "windowfocus", "--sync", wid)
            try:
                yield wid
            except Exception:
                artifact = os.getenv("ARTIFACT_DIR")
                if artifact:
                    pathlib.Path(artifact).mkdir(parents=True, exist_ok=True)
                    subprocess.run(["import", "-window", wid, str(pathlib.Path(artifact) / "calendar.png")])
                print((root / "desktop.log").read_text(), file=sys.stderr)
                raise

    def region(x, y, w, h):
        """屏幕上一块区域的像素摘要，用来判断提示框是否出现。"""
        return command("import", "-window", "root", "-crop", f"{w}x{h}+{x}+{y}", "+repage", "-format", "%#", "info:")

    mailbox = root / "outlook"
    config = root / "outlook.json"
    config.write_text(json.dumps(dict(kind="outlook", address=ADDRESS, base=f"http://127.0.0.1:{GRAPH}",
                                      client_id="00000000-1e77-4de5-8000-000000000001")))
    with process([BIN / "parley-mock", "--me", ADDRESS, "--graph-port", GRAPH,
                  "--imap-port", GRAPH + 1, "--smtp-port", GRAPH + 2], root / "mock.log"):
        wait_for("模拟邮箱启动", lambda: "IMAP" in (root / "mock.log").read_text())
        with desktop("--account", config, "--mailbox", mailbox, "--email", "samples/maya-meeting.eml") as wid:
            # 停在带 title 的“设置”按钮上：片刻后出现提示，按下鼠标后消失。
            settings = control("button|push button", "Settings")
            rect = settings.get_extents(Atspi.CoordType.SCREEN)
            x, y = rect.x + rect.width // 2, rect.y + rect.height // 2
            # 提示从指针处向右展开，比按钮宽：只看按钮右边的一块，不受按钮悬停样式影响。
            tip = (rect.x + rect.width + 4, max(0, y - 60), 160, 120)
            command("xdotool", "mousemove", 640, 400)
            time.sleep(0.8)
            before = region(*tip)
            command("xdotool", "mousemove", x, y)
            wait_for("停留后显示 title 提示", lambda: region(*tip) != before, 10)
            command("xdotool", "click", "1")
            wait_for("按下后提示消失", lambda: region(*tip) == before, 10)
            press("Mail accounts")

            press("Connect")
            registry = root / "config/accounts.json"
            wait_for("连接 Outlook", lambda: registry.exists() and ADDRESS in registry.read_text(), 60)

        with desktop():
            # 先在设置里读取日历列表：有了日历缓存，新建的日程随即显示在日历中。
            press("Settings")
            press("Mail accounts")
            click_node(control(None, f"Choose calendars to sync for {ADDRESS}"))
            press("Read calendar list")
            wait_for("读取日历列表", lambda: any(root.rglob("calendar.json")), 30)
            press("Close")
            press("Calendar")
            press("New event")
            control("dialog", "New event")
            replace("Title", "Planning")

            # 新日程从下一个整点开始，接近午夜时跨到第二天：结束日期与开始日期的间隔保持不变。
            first = datetime.date.fromisoformat(value("Start date (YYYY-MM-DD)"))
            span = datetime.date.fromisoformat(value("End date (YYYY-MM-DD)")) - first
            # 日期取两周后（在日历缓存的范围内）。宽松输入，离开输入框后改成标准写法；结束日期跟着移动。
            typed = datetime.date.today() + datetime.timedelta(days=14)
            picked = typed + datetime.timedelta(days=1)
            replace("Start date (YYYY-MM-DD)", f"{typed.year}/{typed.month}/{typed.day}")
            command("xdotool", "key", "Tab")
            expect("Start date (YYYY-MM-DD)", typed.isoformat())
            expect("End date (YYYY-MM-DD)", (typed + span).isoformat())
            replace("Start time (HH:MM)", "930")
            command("xdotool", "key", "Tab")
            expect("Start time (HH:MM)", "09:30")
            focus_entry("Start time (HH:MM)")
            command("xdotool", "key", "Up")
            expect("Start time (HH:MM)", "09:45")
            replace("End time (HH:MM)", "11")
            command("xdotool", "key", "Tab")
            expect("End time (HH:MM)", "11:00")

            replace("Location", "Room 4")

            # 月历：打开后焦点在当前日期上，→ 移到下一天，Enter 选中并收起。
            press("Choose start date")
            control("dialog", "Choose start date")
            day = lambda d: f"{d:%A}, {d:%B} {d.day}, {d.year}"
            wait_for("月历焦点在输入的日期上", lambda: any(
                n == day(typed) and node.get_state_set().contains(Atspi.StateType.FOCUSED)
                for node, _, n in nodes()))
            command("xdotool", "key", "Right")
            wait_for("月历焦点移到下一天", lambda: any(
                n == day(picked) and node.get_state_set().contains(Atspi.StateType.FOCUSED)
                for node, _, n in nodes()))
            command("xdotool", "key", "Return")
            expect("Start date (YYYY-MM-DD)", picked.isoformat())
            wait_for("月历收起", lambda: not any(r == "dialog" and n == "Choose start date" for _, r, n in nodes()))

            press("Create")
            def created():
                # 日历缓存在账号的邮箱目录中（连接时由程序决定）。
                events = [e for cache in root.rglob("calendar.json")
                          for e in json.loads(cache.read_text())["events"] if e["subject"] == "Planning"]
                return events and events[0]
            wait_for("日程写入日历", created, 30)
            event = created()
            start = int(datetime.datetime(picked.year, picked.month, picked.day, 9, 45,
                                          tzinfo=datetime.timezone.utc).timestamp())
            end = start + 4500 + int(span.total_seconds())
            assert (event["start"], event["end"], event["location"]) == (start, end, "Room 4"), event

        # 同步在后台进行时日历照常可用：打开时的同步放慢，同步途中打开日历、翻到下个月、开始填写新日程。
        # 同步到一封新邮件后邮件视图会重建，日历页的月份和弹窗中填写的内容都要保留。
        def mock(path, body):
            with urllib.request.urlopen(f"http://127.0.0.1:{GRAPH}/mock/{path}", body.encode(), timeout=5):
                pass
        mock("deliver", "From: Maya <maya@example.com>\r\nTo: Lin <lin@example.com>\r\n"
                        "Subject: Agenda\r\nMessage-ID: <agenda@example.com>\r\n"
                        "Date: Fri, 11 Dec 2026 09:00:00 +0000\r\n\r\nSee you at the planning meeting.\r\n")
        mock("stall-delta", "8000")
        # 间隔为 0 时连打开时的那次同步也不做：这次打开照常同步。
        os.environ["PARLEY_SYNC_INTERVAL_SECONDS"] = "3600"
        with desktop():
            press("Calendar")
            # 同步还在进行：日历的“刷新”按钮显示为“正在同步”。
            control("button|push button", "Syncing…", timeout=10)
            press("Next month")
            wait_for("翻到下个月", lambda: control("button|push button", "This month")
                     .get_state_set().contains(Atspi.StateType.ENABLED))
            press("New event")
            control("dialog", "New event")
            replace("Title", "Retro")
            # 不受控的文字框在重绘前，无障碍树里读不到刚输入的字；同步结束后弹窗重建，按保存的表单显示。
            time.sleep(0.5)
            assert find("button|push button", "Syncing…") is not None, "填写完之前同步已经结束，没有覆盖同步途中的情形"
            mock("stall-delta", "0")
            control("button|push button", "Refresh", timeout=90)
            # 同步结束后（邮件视图已重建）弹窗和填写的内容仍在，仍是下个月。
            time.sleep(1)
            control("dialog", "New event")
            expect("Title", "Retro")
            assert control("button|push button", "This month").get_state_set().contains(Atspi.StateType.ENABLED)
            press("Create")
            wait_for("同步后照常新建日程", lambda: any(
                e["subject"] == "Retro" for cache in root.rglob("calendar.json")
                for e in json.loads(cache.read_text())["events"]), 30)
    print("通过：日历新建日程，日期和时间宽松输入、方向键调整、月历选日期；按钮停留后显示提示；"
          "同步进行中可以打开日历，同步结束后月份和正在填写的日程保留")


if __name__ == "__main__":
    if len(sys.argv) == 1:
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run(["dbus-run-session", "--", sys.executable, __file__, tmp], check=True)
    else:
        run(pathlib.Path(sys.argv[1]))
