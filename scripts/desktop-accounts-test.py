#!/usr/bin/env python3
"""Linux 桌面验收，用隔离的 Secret Service、两个模拟邮箱和真实 WebView 验证连接账号和切换显示的邮箱。"""
import contextlib
import imaplib
import email
import email.policy
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request

BIN = pathlib.Path(os.environ.get("BIN", "target/debug")).resolve()
PASSWORD = "abcd efgh ijkl mnop"


def wait_for(description, check, timeout=45):
    deadline = time.monotonic() + timeout
    error = None
    while time.monotonic() < deadline:
        try:
            if check():
                return
        except sqlite3.OperationalError as e:
            # 应用正在创建数据库或写入时，只读连接可能短暂报错（例如“attempt to write a readonly
            # database”）：当作还没等到，继续重试。只在等待中这样处理，断言照常报错。
            error = e
        time.sleep(0.25)
    raise RuntimeError(f"等待超时：{description}" + (f"（最后一次读取出错：{error}）" if error else ""))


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


def deliver(port, marker, address, sender="maya@example.com", subject="Pilot", lines=0):
    """lines：正文在标记之后再加多少行，让邮件卡片足够高。"""
    body = "\r\n".join([marker, *(f"Line {n} of {marker}." for n in range(1, lines + 1))])
    raw = (f"From: {sender}\r\nTo: {address}\r\nSubject: {subject}\r\n"
           f"Message-ID: <{marker}@example.com>\r\n\r\n{body}")
    with urllib.request.urlopen(f"http://127.0.0.1:{port}/mock/deliver", raw.encode(), timeout=3):
        return True


def contains(directory, marker):
    path = directory / "letterdesk.sqlite3"
    if not path.exists():
        return False
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        return bool(db.execute("select count(*) from messages where instr(mime,?)",
                               (marker.encode(),)).fetchone()[0])


def draft_contains(directory, text):
    path = directory / "reply-drafts.sqlite3"
    if not path.exists():
        return False
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        return bool(db.execute("select count(*) from drafts where instr(html, ?) > 0", (text,)).fetchone()[0])


def draft_sender(directory, text):
    """含有 text 的本地回信草稿所选的发件地址；没有这份草稿或用主地址时为 None。"""
    path = directory / "reply-drafts.sqlite3"
    if not path.exists():
        return None
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        row = db.execute("select sender from drafts where instr(html, ?) > 0", (text,)).fetchone()
        return row[0] if row else None


def run(root):
    os.environ.update(XDG_RUNTIME_DIR=str(root / "runtime"), XDG_DATA_HOME=str(root / "data"),
                      LETTERDESK_CONFIG_DIR=str(root / "config"))
    os.environ.pop("LETTERDESK_GMAIL_APP_PASSWORD", None)
    (root / "runtime").mkdir(mode=0o700)
    control = root / "runtime/keyring"
    control.mkdir(mode=0o700)
    os.environ["GNOME_KEYRING_CONTROL"] = str(control)
    subprocess.run(["gnome-keyring-daemon", "--unlock", "--components=secrets",
                    "--control-directory", str(control)], input=b"letterdesk-test", check=True)

    registry = root / "config/accounts.json"

    def registered(address, provider="gmail"):
        return registry.exists() and any(
            p["account"]["address"] == address and p["account"]["kind"] == provider
            for p in json.loads(registry.read_text())["profiles"])

    def hidden():
        """合并视图中隐藏的账号（邮件栏顶部的邮箱切换器保存的）。"""
        return json.loads(registry.read_text()).get("hidden") or []

    @contextlib.contextmanager
    def desktop(*args, interval=0):
        env = dict(os.environ, LETTERDESK_SYNC_INTERVAL_SECONDS=str(interval))
        if not args:
            env["LETTERDESK_GMAIL_APP_PASSWORD"] = "unused-command-line-override"
        with process([BIN / "letterdesk-desktop", *args], root / "desktop.log", env) as app:
            wid = command("timeout", "60", "xdotool", "search", "--sync", "--name", "^Parley$").splitlines()[-1]
            def painted():
                if app.poll() is not None:
                    raise RuntimeError((root / "desktop.log").read_text())
                return int(command("import", "-window", wid, "-crop", "75x50+0+0",
                                   "+repage", "-format", "%k", "info:")) > 12
            wait_for("邮箱窗口首帧", painted, 60)
            # Xvfb 没有窗口管理器：主动给窗口焦点，AccessKit 才报告控件的焦点状态。
            command("xdotool", "windowfocus", "--sync", wid)
            try:
                yield
            except Exception:
                artifact = os.getenv("ARTIFACT_DIR")
                if artifact:
                    pathlib.Path(artifact).mkdir(parents=True, exist_ok=True)
                    subprocess.run(["import", "-window", wid, str(pathlib.Path(artifact) / "accounts.png")])
                print((root / "desktop.log").read_text(), file=sys.stderr)
                raise

    # Native（AccessKit）只在辅助技术总线标为启用时提供无障碍树。
    subprocess.run(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus",
                    "--method", "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>"],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10)
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    def nodes(root=None):
        """遍历可访问性树（或其中一个节点之下）。上一个窗口退出后，它的节点可能短暂残留，读取时跳过。"""
        pending = [root or Atspi.get_desktop(0)]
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

    def control(role, name):
        found = []
        def locate():
            found[:] = [n for n, r, label in nodes() if (role is None or r in role.split("|")) and label == name]
            return bool(found)
        try:
            wait_for(name, locate, 15)
        except RuntimeError:
            print([(r, label) for _, r, label in nodes() if r in
                   ("button", "push button", "password text", "entry", "dialog", "text", "alert")], file=sys.stderr)
            raise
        return found[0]

    def click_node(node):
        # 设置窗口内容较长时（例如英文界面下 Outlook 的连接表单）按钮可能在可见区域之外，先滚动到可见处。
        try:
            if node.scroll_to(Atspi.ScrollType.ANYWHERE):
                time.sleep(0.3)
        except (GLib.Error, AttributeError):
            pass
        rect = node.get_extents(Atspi.CoordType.SCREEN)
        command("xdotool", "mousemove", str(rect.x + rect.width//2), str(rect.y + rect.height//2), "click", "1")

    def press(name):
        def enabled_button():
            node = control("button|push button|toggle button", name)
            if not node.get_state_set().contains(Atspi.StateType.ENABLED):
                return False
            click_node(node)
            return True
        wait_for(name + "可点击", enabled_button)

    def focus_entry(role, name):
        def focus():
            field = control(role, name)
            click_node(field)
            return field.get_state_set().contains(Atspi.StateType.FOCUSED)
        wait_for(name + "接收焦点", focus)

    def open_reply():
        """只浏览时回信面板收起：点当前邮件上的“回复”展开它。已展开时不用再点。

        同步中阅读区照常显示，“回复”按钮停用；同步带来新邮件时界面会重建，按钮可能刚好消失。"""
        def opened():
            if any(r in ("entry", "text") and n == "Message body" for _, r, n in nodes()):
                return True
            for node, role, name in nodes():
                if role == "article" and name.startswith("Current message: "):
                    for button, r, n in nodes(node):
                        if r in ("button", "push button") and n.startswith("Reply to "):
                            try:
                                if button.get_state_set().contains(Atspi.StateType.ENABLED):
                                    click_node(button)
                            except GLib.Error:
                                pass
                            break
            return False
        wait_for("展开回信面板", opened)

    def write_reply(text):
        open_reply()
        focus_entry("entry|text", "Message body")
        command("xdotool", "key", "ctrl+Home")
        command("xdotool", "type", "--delay", "30", text)

    def sent(port, address):
        with imaplib.IMAP4("127.0.0.1", port) as inbox:
            inbox.login(address, PASSWORD)
            inbox.select('"[Gmail]/Sent Mail"', readonly=True)
            uids = inbox.uid("SEARCH", None, "ALL")[1][0].split()
            if not uids:
                return None
            rows = inbox.uid("FETCH", uids[-1], "(BODY.PEEK[])")[1]
            return email.message_from_bytes(next(row[1] for row in rows if isinstance(row, tuple)),
                                            policy=email.policy.default)

    def shared_seen(port, address):
        with imaplib.IMAP4("127.0.0.1", port) as inbox:
            inbox.login(address, PASSWORD)
            inbox.select("INBOX", readonly=True)
            uid = inbox.uid("SEARCH", None, "HEADER", "Message-ID", '"<shared-message@example.com>"')[1][0]
            assert uid and b" " not in uid
            return b"\\Seen" in inbox.uid("FETCH", uid, "(FLAGS)")[1][0]

    def find(name):
        """当前可访问性树中名为 name 的节点，没有时为 None（不等待）。"""
        return next((n for n, _, label in nodes() if label == name), None)

    def show(current, item, expected):
        """用邮件栏顶部的邮箱切换器选择显示的邮箱。切换后界面会重建当前对话，
        点击可能恰好落在重绘中的菜单上：没有生效就重新打开菜单再选。"""
        def choose():
            if hidden() == expected:
                return True
            if find(item) is None:
                button = find(f"Showing: {current}")
                if button is not None:
                    click_node(button)
                time.sleep(0.5)
            node = find(item)
            if node is not None:
                click_node(node)
            time.sleep(1)
            return hidden() == expected
        wait_for(f"选择 {item}", choose)

    def open_panel():
        press("Settings")
        press("Mail accounts")
        control("button|push button", "Close")

    addresses = ["first@example.com", "second@example.com"]
    alias = "project@example.com"
    directories = [root / "first", root / "second"]
    with contextlib.ExitStack() as stack:
        for i, (address, directory) in enumerate(zip(addresses, directories)):
            graph, imap, smtp = 29410+i, 21410+i, 20410+i
            stack.enter_context(process([BIN / "letterdesk-mock", "--me", address,
                                         "--graph-port", str(graph), "--imap-port", str(imap),
                                         "--smtp-port", str(smtp)], root / f"mock-{i}.log"))
            wait_for("模拟邮箱启动", lambda: "IMAP" in (root / f"mock-{i}.log").read_text())
            deliver(graph, f"original-{i}", address)
            config = root / f"{i}.json"
            config.write_text(json.dumps(dict(kind="gmail", address=address,
                                              mock=f"127.0.0.1:{imap}:{smtp}", days=0)))
            subprocess.run([BIN / "letterdesk", "sync", "gmail", "--user", address, "--mock",
                            f"127.0.0.1:{imap}:{smtp}", "--all", "--out", directory],
                           env=dict(os.environ, LETTERDESK_GMAIL_APP_PASSWORD=PASSWORD), check=True)
            with desktop("--account", config, "--mailbox", directory):
                open_panel()
                focus_entry("password text", "App password")
                command("xdotool", "type", "--delay", "15", PASSWORD)
                press("Connect")
                wait_for("在桌面保存 " + address, lambda: registered(address))
                assert PASSWORD not in registry.read_text()
                if i == 0:
                    open_panel()
                    click_node(control(None, f"Edit signature for {address}"))
                    focus_entry("entry|text", "Email signature")
                    command("xdotool", "type", "First account signature")
                    press("Save signature")
                    wait_for("签名已保存", lambda: json.loads(registry.read_text())["profiles"][0]
                             .get("signature") == "First account signature")
                    open_panel()
                    click_node(control(None, f"Edit aliases for {address}"))
                    focus_entry("entry|text", "Existing address aliases (one per line)")
                    command("xdotool", "type", alias)
                    press("Save aliases")
                    wait_for("别名已保存", lambda: json.loads(registry.read_text())["profiles"][0]
                             .get("aliases") == [alias])

        with desktop(interval=3):
            # 新连接的账号都显示；先只看第二邮箱。
            show("All mailboxes", "Show only second@example.com", ["gmail-first@example.com"])
            control("button|push button", "Showing: second@example.com")
            deliver(29411, "after-restart", addresses[1])
            wait_for("重启后定时收取第二邮箱", lambda: contains(directories[1], "after-restart"))
            write_reply("Keep this draft.")
            wait_for("第二账号本地草稿", lambda: draft_contains(directories[1], "Keep this draft."))
            deliver(29411, "during-edit", addresses[1])
            time.sleep(4)
            assert not contains(directories[1], "during-edit"), "输入期间触发了定时同步"
            show("second@example.com", "Show only first@example.com", ["gmail-second@example.com"])
            control("button|push button", "Showing: first@example.com")
            deliver(29410, "first-account-only", addresses[0])
            deliver(29411, "hidden-still-syncs", addresses[1])
            wait_for("第一邮箱后台收信", lambda: contains(directories[0], "first-account-only"))
            wait_for("隐藏的第二邮箱照常同步", lambda: contains(directories[1], "hidden-still-syncs"))
            assert not contains(directories[1], "first-account-only")
            write_reply("Reply from first.")
            wait_for("第一邮箱本地草稿", lambda: draft_contains(directories[0], "Reply from first."))

            # 按键选择下拉项可能在界面重绘时落空：确认草稿已记下别名再发送，没有记下就重选。
            def choose_alias():
                if draft_sender(directories[0], "Reply from first.") == alias:
                    return True
                click_node(control("combo box", "From"))
                command("xdotool", "key", "End", "Return")
                time.sleep(1)
                return draft_sender(directories[0], "Reply from first.") == alias
            wait_for("草稿选用别名发件", choose_alias)
            press("Send")
            wait_for("从当前账号发出回信", lambda: sent(21410, addresses[0]) is not None)
            message = sent(21410, addresses[0])
            assert message["From"].addresses[0].addr_spec == alias
            plain = message.get_body(preferencelist=("plain",)).get_content()
            assert "Reply from first." in plain
            assert plain.count("First account signature") == 1
            assert plain.index("Reply from first.") < plain.index("First account signature")
            assert not draft_contains(directories[1], "First account signature")
            assert sent(21411, addresses[1]) is None
            assert not draft_contains(directories[0], "Keep this draft.")
            assert draft_contains(directories[1], "Keep this draft.")
        with desktop():
            # 重启后仍只看第一邮箱；快捷键 Ctrl+2 只看第二邮箱，再从菜单恢复全部邮箱。
            click_node(control("button|push button", "Showing: first@example.com"))
            control("button|push button", "Show only second@example.com")
            command("xdotool", "key", "ctrl+2")
            wait_for("快捷键只看第二邮箱", lambda: hidden() == ["gmail-first@example.com"])
            control("button|push button", "Showing: second@example.com")
            show("second@example.com", "Show all mailboxes", [])
            control("button|push button", "Showing: All mailboxes")
            for i in range(2):
                # 正文较长：打开对话时下面那封的底部在视野之外。
                deliver(29410+i, "shared-message", ", ".join([*addresses, alias]),
                        "Nora Demo <nora@example.com>", "Both mailboxes", lines=12)
            press("Sync")
            wait_for("同步全部邮箱", lambda: all(contains(d, "shared-message") for d in directories))

        with desktop():
            # 两个账号都收到同一封信，重启后在同一条时间线中选择回信账号。
            press("Open conversation with Nora Demo")
            reply_first = control("button|push button", "Reply to Both mailboxes from first@example.com")
            # 打开对话并滚到底部：两封邮件的底部都看过了，各自在原邮箱自动标为已读。
            # 打开时只有最上面一封的卡片底部在视野内，下面那封还没看到底部，仍是未读。
            both = lambda: [shared_seen(21410, addresses[0]), shared_seen(21411, addresses[1])]
            wait_for("最上面一封自动标为已读", lambda: any(both()))
            time.sleep(3)
            assert not all(both()), "还没浏览到底部的邮件被标为已读"
            rect = reply_first.get_extents(Atspi.CoordType.SCREEN)
            command("xdotool", "mousemove", str(rect.x + rect.width//2), str(rect.y + rect.height//2))
            def read_to_bottom():
                command("xdotool", "click", "--repeat", "10", "--delay", "30", "5")
                return shared_seen(21410, addresses[0]) and shared_seen(21411, addresses[1])
            wait_for("浏览到底部后自动标为已读", read_to_bottom)
            # 手动标回未读只改这一封，留在对话里时也不会再被自动标为已读。
            press("Mark as unread · first@example.com")
            wait_for("仅第一邮箱标回未读", lambda: not shared_seen(21410, addresses[0]))
            command("xdotool", "click", "--repeat", "10", "--delay", "30", "4")
            command("xdotool", "click", "--repeat", "10", "--delay", "30", "5")
            time.sleep(3)
            assert not shared_seen(21410, addresses[0]) and shared_seen(21411, addresses[1])
            press("Mark as read · first@example.com")
            wait_for("再手动标为已读", lambda: shared_seen(21410, addresses[0]))
            control("button|push button", "Mark as unread · second@example.com")
            write_reply("Keep second copy.")
            wait_for("第二邮箱保留回信", lambda: draft_contains(directories[1], "Keep second copy."))
            press("Reply to Both mailboxes from first@example.com")
            control("button|push button", "Reply to Both mailboxes from second@example.com")
            write_reply("Answer first copy.")
            wait_for("第一邮箱单独保存回信", lambda: draft_contains(directories[0], "Answer first copy."))
            press("Send")
            def sent_shared():
                message = sent(21410, addresses[0])
                return message and message["In-Reply-To"] == "<shared-message@example.com>"
            wait_for("从原信所在的第一邮箱发出", sent_shared)
            message = sent(21410, addresses[0])
            assert message["From"].addresses[0].addr_spec == addresses[0]
            assert [a.addr_spec for a in message["To"].addresses] == ["nora@example.com"]
            assert "Answer first copy." in message.get_body(preferencelist=("plain",)).get_content()
            assert not message["Cc"]
            assert sent(21411, addresses[1]) is None
            assert draft_contains(directories[1], "Keep second copy.")
        # 模拟系统浏览器完成本机 PKCE 回调，再从系统凭据管理器恢复 Outlook 登录。
        browser = root / "browser.py"
        launches = root / "browser-launches"
        browser.write_text(
            "#!/usr/bin/python3\nimport pathlib, sys, urllib.request\n"
            "assert sys.argv[1].startswith('http://127.0.0.1:29410/')\n"
            f"with pathlib.Path({str(launches)!r}).open('a') as f: f.write('login\\n')\n"
            "urllib.request.urlopen(sys.argv[1], timeout=10).read()\n"
        )
        browser.chmod(0o700)
        os.environ["BROWSER"] = str(browser)
        config = root / "outlook.json"
        config.write_text(json.dumps(dict(kind="outlook", address=addresses[0],
                                          base="http://127.0.0.1:29410",
                                          client_id="00000000-1e77-4de5-8000-000000000001")))
        outlook = root / "outlook"
        with desktop("--account", config, "--mailbox", outlook, "--email", "samples/maya-meeting.eml"):
            open_panel()
            press("Connect")
            wait_for("在桌面授权 Outlook", lambda: registered(addresses[0], "outlook"))
        with desktop(interval=3):
            deliver(29410, "outlook-after-restart", addresses[0])
            wait_for("从已保存的 Outlook 登录定时收信", lambda: contains(outlook, "outlook-after-restart"))
        assert launches.read_text().splitlines() == ["login"]
    print("通过：桌面连接和恢复 Gmail 与 Outlook，定时收信，切换显示的邮箱（隐藏的邮箱照常同步），统一视图浏览到底部自动标为已读、按来源标回未读、回信并保留另一账号的草稿")


if __name__ == "__main__":
    if len(sys.argv) == 1:
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run(["dbus-run-session", "--", sys.executable, __file__, tmp], check=True)
    else:
        run(pathlib.Path(sys.argv[1]))
