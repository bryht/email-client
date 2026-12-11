#!/usr/bin/env python3
"""Linux 桌面验收：写新邮件。

1. 在来信 iframe 中点击 mailto: 链接，应用内打开新邮件，收件人、抄送、主题和正文已预填；
2. 补写正文后关闭程序，重启后从“写信”入口找回草稿并发送；
3. 点“写信”从空白开始写一封并发送；
4. 在时间线转发一封带附件的来信，附件和原信引用随转发发出；回信面板只在点“回复”后展开，
   写到一半的回信或转发在切换到其他对话时收起，回来时接着写；
5. 新邮件草稿同步到邮箱草稿箱，另一个邮箱目录（另一台设备）同步后继续编辑并发出，草稿箱随之清理；
6. 在没有已缓存邮件的邮箱中从日历写信，切换视图、保存关闭、重启恢复后发出。
发出的邮件通过模拟 Gmail 的 IMAP 在“已发送”中核对，本地新邮件草稿随之删除。
需要 Xvfb、xdotool、ImageMagick 和 AT-SPI：
  xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-compose-test.py
"""
import contextlib
import email
import email.policy
import imaplib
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
SAMPLES = pathlib.Path(__file__).resolve().parent.parent / "samples"
PASSWORD = "abcd efgh ijkl mnop"
IMAP, SMTP, GRAPH = 21610, 20610, 29610
# 与 xvfb-run 的 "-screen 0 1280x820x24" 一致。
SCREEN_HEIGHT = 820
LINK_MAIL = (
    "From: Dana Wu <dana@example.com>\r\nTo: Lin Chen <lin@example.com>\r\n"
    "Subject: Contacts\r\nDate: Wed, 1 Apr 2026 09:00:00 +0000\r\n"
    "Message-ID: <contacts@example.com>\r\nMIME-Version: 1.0\r\n"
    "Content-Type: multipart/mixed; boundary=BOUNDARY\r\n\r\n"
    "--BOUNDARY\r\nContent-Type: text/html; charset=utf-8\r\n\r\n"
    "<p>Budget questions go to Casey:</p>"
    "<p><a href=\"mailto:casey@example.com?cc=dana@example.com&amp;subject=Budget%20question"
    "&amp;body=Hi%20Casey%2C\" style=\"font-size:28px\">Write to Casey</a></p>\r\n"
    "--BOUNDARY\r\nContent-Type: text/csv; name=\"budget.csv\"\r\n"
    "Content-Disposition: attachment; filename=\"budget.csv\"\r\n\r\nquarter,amount\r\nQ2,120\r\n"
    "--BOUNDARY--\r\n"
)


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


def sent(subject):
    with imaplib.IMAP4("127.0.0.1", IMAP) as imap:
        imap.login("lin@example.com", PASSWORD)
        imap.select('"[Gmail]/Sent Mail"', readonly=True)
        for uid in imap.uid("SEARCH", None, "ALL")[1][0].split():
            rows = imap.uid("FETCH", uid, "(BODY.PEEK[])")[1]
            raw = next(row[1] for row in rows if isinstance(row, tuple))
            message = email.message_from_bytes(raw, policy=email.policy.default)
            if message["Subject"] == subject:
                return message
    return None


def drafts_folder():
    """邮箱草稿箱中各草稿的主题。"""
    with imaplib.IMAP4("127.0.0.1", IMAP) as imap:
        imap.login("lin@example.com", PASSWORD)
        imap.select('"[Gmail]/Drafts"', readonly=True)
        subjects = []
        for uid in imap.uid("SEARCH", None, "ALL")[1][0].split():
            rows = imap.uid("FETCH", uid, "(BODY.PEEK[HEADER])")[1]
            raw = next((row[1] for row in rows if isinstance(row, tuple)), None)
            if raw is None:
                continue  # 应用正在清理草稿：搜索之后、读取之前已被删除。
            subjects.append(email.message_from_bytes(raw, policy=email.policy.default)["Subject"])
        return subjects


def new_drafts(directory):
    path = directory / "new-drafts.sqlite3"
    if not path.exists():
        return []
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        if not db.execute("SELECT 1 FROM sqlite_schema WHERE name='new_drafts'").fetchone():
            return []
        return db.execute("SELECT recipient, cc, subject, html FROM new_drafts").fetchall()


def reply_drafts(directory):
    path = directory / "reply-drafts.sqlite3"
    if not path.exists():
        return []
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        if not db.execute("SELECT 1 FROM sqlite_schema WHERE name='drafts'").fetchone():
            return []
        return [html for (html,) in db.execute("SELECT html FROM drafts").fetchall()]


def run(root):
    os.environ.update(LETTERDESK_CONFIG_DIR=str(root / "config"), LETTERDESK_SYNC_INTERVAL_SECONDS="0",
                      LETTERDESK_GMAIL_APP_PASSWORD=PASSWORD)
    # Native（AccessKit）只在辅助技术总线标为启用时提供无障碍树；WebKitGTK 不需要，没有会话总线时跳过。
    subprocess.run(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus",
                    "--method", "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>"],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10)

    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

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

    def control(role, name, timeout=15):
        found = []
        def locate():
            found[:] = [n for n, r, label in nodes() if r in role.split("|") and label == name]
            return bool(found)
        try:
            wait_for(name, locate, timeout)
        except RuntimeError:
            print(sorted({(r, label) for _, r, label in nodes() if label}), file=sys.stderr)
            raise
        return found[0]

    def field_value(label, value):
        # WebKit 版本之间，可访问名称有时包含输入值，有时只有字段标签。
        def matches():
            return any(role == "entry" and name in (label, f"{label} {value}")
                       and Atspi.Text.get_text(node, 0, -1) == value for node, role, name in nodes())
        wait_for(f"{label} = {value}", matches)

    def click_node(node):
        rect = node.get_extents(Atspi.CoordType.SCREEN)
        # 邮件信头的按钮多了会换行，按钮可能落在屏幕外：像用户一样先把它滚进可见范围。
        if rect.y < 0 or rect.y + rect.height > SCREEN_HEIGHT:
            node.scroll_to(Atspi.ScrollType.ANYWHERE)
            time.sleep(0.5)
            rect = node.get_extents(Atspi.CoordType.SCREEN)
        command("xdotool", "mousemove", str(rect.x + rect.width // 2), str(rect.y + rect.height // 2),
                "click", "1")

    def press(name):
        def enabled():
            node = control("button|push button|toggle button", name)
            if not node.get_state_set().contains(Atspi.StateType.ENABLED):
                return False
            click_node(node)
            return True
        wait_for(name + "可点击", enabled)

    def heading(name):
        return any(r == "heading" and n == name for _, r, n in nodes())

    def editor_text():
        return " ".join(Atspi.Text.get_text(node, 0, -1) for node, role, name in nodes()
                        if role in ("entry", "text") and name == "Message body")

    def type_into(role, name, text):
        def focus():
            field = control(role, name)
            click_node(field)
            return field.get_state_set().contains(Atspi.StateType.FOCUSED)
        wait_for(name + "接收焦点", focus)
        command("xdotool", "key", "End")
        command("xdotool", "type", "--delay", "30", text)

    @contextlib.contextmanager
    def desktop(mailbox=None, sample=False):
        args = [BIN / "letterdesk-desktop", "--my-name", "Lin Chen"]
        if sample:
            args.extend(["--email", SAMPLES / "maya-meeting.eml"])
        else:
            args.extend(["--mailbox", mailbox or mail, "--account", account])
        log = root / "desktop.log"
        with process(args, log) as app:
            wid = None
            def painted():
                nonlocal wid
                if app.poll() is not None:
                    raise RuntimeError(f"应用在首帧前退出（{app.returncode}）")
                try:
                    windows = subprocess.check_output(
                        ["xdotool", "search", "--all", "--onlyvisible", "--pid", str(app.pid), "--name", "^Parley$"],
                        stderr=subprocess.DEVNULL, text=True, timeout=3,
                    ).splitlines()
                    if not windows:
                        return False
                    wid = windows[0]
                    result = subprocess.check_output(
                        ["import", "-window", wid, "-crop", "75x50+0+0", "+repage", "-format", "%k", "info:"],
                        stderr=subprocess.DEVNULL, text=True, timeout=3,
                    )
                except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                    return False
                return int(result) > 12
            try:
                wait_for("窗口首帧", painted, 60)
                # Xvfb 没有窗口管理器：把键盘焦点交给窗口，Native 才会在无障碍树中报告焦点。
                subprocess.run(["xdotool", "windowfocus", "--sync", wid], stderr=subprocess.DEVNULL, timeout=10)
                yield
            except Exception:
                artifact = os.getenv("ARTIFACT_DIR")
                if artifact:
                    path = pathlib.Path(artifact)
                    path.mkdir(parents=True, exist_ok=True)
                    (path / "compose.log").write_bytes(log.read_bytes())
                    if wid is not None:
                        subprocess.run(["import", "-window", wid, str(path / "compose.png")])
                print(log.read_text(), file=sys.stderr)
                raise

    def stall_imap(ms):
        with urllib.request.urlopen(f"http://127.0.0.1:{GRAPH}/mock/stall-imap", str(ms).encode(), timeout=3):
            pass

    mail = root / "mail"
    account = root / "account.json"
    account.write_text(json.dumps(dict(kind="gmail", address="lin@example.com",
                                       mock=f"127.0.0.1:{IMAP}:{SMTP}", days=0)))
    with process([BIN / "letterdesk-mock", "--mailbox", SAMPLES, "--graph-port", str(GRAPH),
                  "--imap-port", str(IMAP), "--smtp-port", str(SMTP)], root / "mock.log"):
        wait_for("模拟邮箱启动", lambda: "IMAP" in (root / "mock.log").read_text())
        with urllib.request.urlopen(f"http://127.0.0.1:{GRAPH}/mock/deliver", LINK_MAIL.encode(), timeout=3):
            pass
        subprocess.run([BIN / "letterdesk", "sync", "gmail", "--user", "lin@example.com", "--mock",
                        f"127.0.0.1:{IMAP}:{SMTP}", "--all", "--out", mail], check=True)

        with desktop():
            # 最新的对话是 Dana 的来信，原文在 iframe 中显示。只浏览时回信面板收起。
            link = control("link", "Write to Casey")
            assert not heading("Reply to Dana Wu"), "只浏览时不应展开回信面板"
            click_node(link)
            control("landmark|section|panel", "New message")
            field_value("To", "casey@example.com")
            field_value("Cc", "dana@example.com")
            field_value("Subject", "Budget question")
            type_into("entry|text", "Message body", " the Q2 numbers are attached.")
            wait_for("新邮件草稿保存到本地", lambda: any(
                "the Q2 numbers are attached." in html and subject == "Budget question" for _, _, subject, html in new_drafts(mail)))

        with desktop():
            # 重启后回信区照常显示；从“写信”入口找回上次的新邮件。
            press("Compose")
            press("Continue editing Budget question · to casey@example.com")
            field_value("Subject", "Budget question")
            press("Send")
            wait_for("从“已发送”中找到新邮件", lambda: sent("Budget question") is not None)
            message = sent("Budget question")
            assert message["To"].addresses[0].addr_spec == "casey@example.com", message["To"]
            assert message["Cc"].addresses[0].addr_spec == "dana@example.com", message["Cc"]
            assert message["In-Reply-To"] is None
            body = message.get_body(preferencelist=("plain",)).get_content()
            assert "Hi Casey, the Q2 numbers are attached." in body, body
            wait_for("发出后删除本地新邮件草稿", lambda: all(s != "Budget question" for _, _, s, _ in new_drafts(mail)))
            # 发出后回到浏览；点“回复”才展开回信面板，“收起”后又只浏览。
            wait_for("新邮件面板关闭", lambda: not heading("New message"))
            assert not heading("Reply to Dana Wu"), "发出新邮件后不应展开回信面板"
            press("Reply to Contacts")
            control("heading|static", "Reply to Dana Wu")
            press("Hide")
            wait_for("收起回信面板", lambda: not heading("Reply to Dana Wu"))

            # 写信按钮在邮件栏里：从日历切回邮件再写信。
            press("Calendar")
            press("Mail")
            press("Compose")
            type_into("entry", "To", "erin@example.com")
            type_into("entry", "Subject", "Kickoff")
            type_into("entry|text", "Message body", "See you Monday.")
            # 焦点在正文中时 Ctrl+Enter 发送新邮件。
            command("xdotool", "key", "ctrl+Return")
            wait_for("第二封新邮件发出", lambda: sent("Kickoff") is not None)
            assert "See you Monday." in sent("Kickoff").get_body(preferencelist=("plain",)).get_content()
            wait_for("草稿全部清理", lambda: not new_drafts(mail))

            # 转发 Dana 的来信：从收到它的邮箱发出，附上原信附件，并引用原信。
            press("Open conversation with Dana Wu")
            press("Forward Contacts")
            control("heading", "Forward")
            field_value("Subject", "Fwd: Contacts")
            type_into("entry", "To", "frank@example.com")
            type_into("entry|text", "Message body", "Please review.")
            wait_for("转发草稿保存到本地", lambda: any(
                s == "Fwd: Contacts" and "Please review." in h for _, _, s, h in new_drafts(mail)))
            # 写到一半去看其他对话：转发面板收起；回到原信时接着写。
            press("Open conversation with Maya Patel")
            wait_for("转发面板随原信收起", lambda: not heading("Forward") and heading("Maya Patel"))
            press("Open conversation with Dana Wu")
            control("heading", "Forward")
            field_value("Subject", "Fwd: Contacts")
            field_value("To", "frank@example.com")
            press("Send")
            wait_for("转发发出", lambda: sent("Fwd: Contacts") is not None)
            message = sent("Fwd: Contacts")
            assert message["To"].addresses[0].addr_spec == "frank@example.com", message["To"]
            assert message["In-Reply-To"] == "<contacts@example.com>", message["In-Reply-To"]
            body = message.get_body(preferencelist=("plain",)).get_content()
            assert "---------- Forwarded message ---------" in body, body
            assert "Budget questions go to Casey" in body and "Please review." in body, body
            attachments = list(message.iter_attachments())
            assert [a.get_filename() for a in attachments] == ["budget.csv"], attachments
            assert "Q2,120" in attachments[0].get_content()
            wait_for("转发后删除本地草稿", lambda: not new_drafts(mail))

            # 同步不锁住联系人列表：服务器很慢时，同步进行中也能打开其他对话，
            # 同步结束后停在刚打开的对话，不被拉回同步开始时的那个。
            stall_imap(1500)
            press("Sync")
            control("button|push button", "Syncing…")
            press("Open conversation with Maya Patel")
            wait_for("同步中打开 Maya 的对话", lambda: heading("Maya Patel"))
            assert any(n == "Syncing…" for _, _, n in nodes()), "应在同步结束前打开对话"
            stall_imap(0)
            control("button|push button", "Sync", timeout=60)
            assert heading("Maya Patel"), "同步结束后应停在 Maya 的对话"

            # 不只能回复最新一封：在 Maya 的对话里选中较早的那封回复。
            assert not heading("Reply to Maya Patel"), "只浏览时不应展开回信面板"
            press("Reply to Re: Pilot meeting")
            control("button|push button", "Reply to Pilot rollout plan (HTML)")
            type_into("entry|text", "Message body", "Replying to the earlier note.")
            wait_for("回信草稿保存到本地", lambda: any(
                "Replying to the earlier note." in h for h in reply_drafts(mail)))
            # 写到一半去看其他对话：回信面板收起；回来时自动展开，写到一半的内容还在。
            press("Open conversation with Dana Wu")
            wait_for("回信面板随原信收起", lambda: not heading("Reply to Maya Patel") and not heading("Maya Patel"))
            assert not heading("Reply to Dana Wu"), "切换对话后不应展开回信面板"
            press("Open conversation with Maya Patel")
            control("heading|static", "Reply to Maya Patel")
            wait_for("回来时写到一半的回信还在", lambda: "Replying to the earlier note." in editor_text())
            # 在回信正文中补一句，用 Ctrl+Enter 发送。
            type_into("entry|text", "Message body", " Thanks.")
            command("xdotool", "key", "ctrl+Return")
            wait_for("回复较早的邮件", lambda: sent("Re: Pilot meeting") is not None)
            message = sent("Re: Pilot meeting")
            assert message["In-Reply-To"] == "<maya-2@example.com>", message["In-Reply-To"]
            assert [a.addr_spec for a in message["To"].addresses] == ["maya@example.com"], message["To"]
            assert "Replying to the earlier note. Thanks." in message.get_body(preferencelist=("plain",)).get_content()
            assert [a.addr_spec for a in message["Cc"].addresses] == ["alex@example.com"], message["Cc"]
            assert "Replying to the earlier note." in message.get_body(preferencelist=("plain",)).get_content()

            # 新邮件草稿写入邮箱草稿箱，另一台设备同步后可以继续编辑并发出。
            press("Compose")
            type_into("entry", "To", "gina@example.com")
            type_into("entry", "Subject", "Roadmap")
            type_into("entry|text", "Message body", "Drafted on the desktop.")
            wait_for("新邮件草稿保存到本地", lambda: any(
                "Drafted on the desktop." in h for _, _, _, h in new_drafts(mail)))
            press("Sync")
            wait_for("草稿写入邮箱草稿箱", lambda: "Roadmap" in drafts_folder())

        laptop = root / "laptop"
        subprocess.run([BIN / "letterdesk", "sync", "gmail", "--user", "lin@example.com", "--mock",
                        f"127.0.0.1:{IMAP}:{SMTP}", "--all", "--out", laptop], check=True)
        with desktop(laptop):
            press("Sync")
            wait_for("另一台设备取回新邮件草稿", lambda: any(
                s == "Roadmap" for _, _, s, _ in new_drafts(laptop)))
            press("Compose")
            press("Continue editing Roadmap · to gina@example.com")
            field_value("Subject", "Roadmap")
            type_into("entry|text", "Message body", " Sent from the laptop.")
            press("Send")
            wait_for("另一台设备发出草稿", lambda: sent("Roadmap") is not None)
            body = sent("Roadmap").get_body(preferencelist=("plain",)).get_content()
            assert "Drafted on the desktop. Sent from the laptop." in body, body
            assert sent("Roadmap")["X-Letterdesk-Draft"] is None
            wait_for("发出后清理邮箱草稿箱", lambda: "Roadmap" not in drafts_folder())

        empty = root / "empty"
        empty.mkdir()
        with desktop(empty):
            control("button|push button", "New message")
            press("Calendar")
            press("Mail")
            press("Compose")
            type_into("entry", "To", "pat@example.com")
            type_into("entry", "Subject", "First letter")
            type_into("entry|text", "Message body", "Hello from an empty mailbox.")
            press("Delete draft")
            control("dialog", "Delete this draft?")
            command("xdotool", "key", "Escape")
            # 等对话框真正关闭再点：遮罩还在时，下一次点击会落在遮罩上。
            wait_for("Esc 关闭删除对话框",
                     lambda: not any(r == "dialog" and n == "Delete this draft?" for _, r, n in nodes()))
            field_value("Subject", "First letter")
            press("Delete draft")
            press("Continue editing")
            # 去日历再切回邮件，写到一半的邮件仍在。
            press("Calendar")
            press("Mail")
            field_value("Subject", "First letter")
            press("Save and close")
            control("button|push button", "New message")
            assert any(s == "First letter" and "empty mailbox." in h for _, _, s, h in new_drafts(empty))

        with desktop(empty):
            press("Continue editing First letter · to pat@example.com")
            press("Send")
            wait_for("空邮箱的第一封邮件发出", lambda: sent("First letter") is not None)
            assert "Hello from an empty mailbox." in sent("First letter").get_body(preferencelist=("plain",)).get_content()
            wait_for("空邮箱发信后清理草稿", lambda: not new_drafts(empty))
            control("button|push button", "Open conversation with pat@example.com")

            press("Compose")
            press("Close")
            press("Compose")
            type_into("entry", "Subject", "Discard this draft")
            press("Delete draft")
            press("Delete")
            wait_for("明确删除后移除本地草稿", lambda: not new_drafts(empty))
            assert sent("Discard this draft") is None

        # 样例模式没有邮箱缓存目录，关闭有内容的草稿前也需要确认。
        with desktop(sample=True):
            press("Compose")
            type_into("entry", "Subject", "Sample draft")
            press("Close")
            control("dialog", "Delete this draft?")
            wait_for("继续编辑按钮获得焦点", lambda: any(
                name == "Continue editing" and node.get_state_set().contains(Atspi.StateType.FOCUSED)
                for node, _, name in nodes()
            ))
            command("xdotool", "key", "Return")
            wait_for("继续编辑后关闭对话框",
                     lambda: not any(r == "dialog" and n == "Delete this draft?" for _, r, n in nodes()))
            field_value("Subject", "Sample draft")
            press("Close")
            press("Delete")
            control("button|push button", "Compose")


def main():
    with tempfile.TemporaryDirectory() as tmp:
        run(pathlib.Path(tmp))
    print("桌面写信验收通过")


if __name__ == "__main__":
    main()
