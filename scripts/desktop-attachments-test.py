#!/usr/bin/env python3
"""Linux 桌面验收：来信的附件。

在真实 WebView 中检查：
1. 带附件的来信在正文上方列出附件（文件名和大小）；
2. 点附件后，附件内容存到临时目录，并用默认应用打开（文件名去掉了路径）；
3. 可能运行程序的附件（.exe）不直接打开，只打开它所在的文件夹，并说明原因。

用 `LETTERDESK_OPEN_WITH` 换成一个只记录参数的小脚本，代替系统默认应用。

需要 Xvfb、xdotool 和 AT-SPI：
  xvfb-run -a -s "-screen 0 1280x820x24" /usr/bin/python3 scripts/desktop-attachments-test.py
"""
import base64
import contextlib
import os
import pathlib
import subprocess
import sys
import tempfile
import time

BIN = pathlib.Path(os.environ.get("BIN", "target/debug")).resolve()
BUTTON = "button|push button"
PDF = b"%PDF-1.4 attachment test"
EXE = b"MZ not really a program"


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


def part(content_type, filename, data):
    encoded = base64.encodebytes(data).decode().replace("\n", "\r\n")
    return (f"--B\r\nContent-Type: {content_type}\r\n"
            f"Content-Disposition: attachment; filename=\"{filename}\"\r\n"
            f"Content-Transfer-Encoding: base64\r\n\r\n{encoded}")


def write_mailbox(directory):
    directory.mkdir()
    raw = ("From: Maya Patel <maya@example.com>\r\nTo: Lin Chen <lin@example.com>\r\n"
           "Date: Mon, 01 Jun 2026 09:00:00 +0000\r\nMessage-ID: <a1@example.com>\r\n"
           "Subject: Signed plan\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=B\r\n\r\n"
           "--B\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe signed plan is attached.\r\n"
           + part("application/pdf", "../plan.pdf", PDF)
           + part("application/octet-stream", "setup.exe", EXE)
           + "--B--\r\n")
    (directory / "a1.eml").write_text(raw)


def write_recorder(root):
    """代替默认应用：把要打开的路径记下来。"""
    log = root / "opened.txt"
    script = root / "open-with.sh"
    script.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{log}'\n")
    script.chmod(0o755)
    return script, log


def run(root):
    recorder, opened_log = write_recorder(root)
    os.environ.update(LETTERDESK_CONFIG_DIR=str(root / "config"), LETTERDESK_SYNC_INTERVAL_SECONDS="0",
                      LETTERDESK_OPEN_WITH=str(recorder))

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

    def find_text(fragment):
        """名称或文字内容中含有 `fragment` 的节点（提示文字是节点的文字内容，不是名称）。"""
        found = []
        for node, _, label in nodes():
            try:
                text = Atspi.Text.get_text(node, 0, -1) if node.get_text_iface() else ""
            except GLib.Error:
                text = ""
            if fragment in label or fragment in (text or ""):
                found.append(node)
        return found

    def control(role, name, timeout=15):
        found = []

        def locate():
            found[:] = find(role, name)
            return bool(found)
        wait_for(name, locate, timeout)
        return found[0]

    def click(node):
        extents = node.get_extents(Atspi.CoordType.SCREEN)
        command("xdotool", "mousemove", extents.x + extents.width // 2, extents.y + extents.height // 2, "click", 1)

    def opened():
        return opened_log.read_text().splitlines() if opened_log.exists() else []

    def scenario():
        # 1. 附件列在邮件里，带大小；显示的是去掉路径后的文件名。
        pdf = control(BUTTON, f"Open attachment plan.pdf ({len(PDF)} B)")
        exe = control(BUTTON, f"Open attachment setup.exe ({len(EXE)} B)")
        print("通过：来信列出两个附件")

        # 2. 点 PDF：存到临时目录（去掉路径），交给默认应用打开。
        click(pdf)
        wait_for("PDF 附件被打开", lambda: len(opened()) == 1)
        path = pathlib.Path(opened()[0])
        assert path.name == "plan.pdf", path
        assert path.read_bytes() == PDF, "打开的文件内容与附件不同"
        assert pathlib.Path(tempfile.gettempdir()) in path.parents, path
        print("通过：点附件后用默认应用打开，文件名去掉了路径")

        # 3. 点 .exe：只打开所在文件夹，并提示原因。
        click(exe)
        wait_for("打开 .exe 所在的文件夹", lambda: len(opened()) == 2)
        folder = pathlib.Path(opened()[1])
        assert folder.is_dir(), f"应打开文件夹，而不是 {folder}"
        assert (folder / "setup.exe").read_bytes() == EXE
        wait_for("说明没有直接打开", lambda: find_text("could run a program, so it was not opened"))
        print("通过：可能运行程序的附件只打开所在文件夹")

    with process([BIN / "letterdesk-desktop", "--mailbox", root / "mail", "--me", "lin@example.com"],
                 root / "desktop.log"):
        command("timeout", "60", "xdotool", "search", "--sync", "--name", "^Parley$")
        control("heading", "Maya Patel", 60)
        try:
            scenario()
        except Exception:
            artifact = os.getenv("ARTIFACT_DIR")
            if artifact:
                pathlib.Path(artifact).mkdir(parents=True, exist_ok=True)
                subprocess.run(["import", "-window", "root", str(pathlib.Path(artifact) / "attachments.png")])
            print((root / "desktop.log").read_text(), file=sys.stderr)
            raise
        finally:
            shot = os.getenv("SCREENSHOT")
            if shot:
                subprocess.run(["import", "-window", "root", shot])


def main():
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        write_mailbox(root / "mail")
        run(root)
    print("桌面附件验收通过")


if __name__ == "__main__":
    main()
