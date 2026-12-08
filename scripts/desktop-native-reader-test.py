#!/usr/bin/env python3
"""用真实 Native 窗口验证来信资源策略。运行前编译 native，然后在 Xvfb 下执行。"""

import email.message
import http.server
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading
import time


def image_pixels(window, color):
    try:
        pixels = subprocess.check_output(
            ["import", "-window", window, "-depth", "8", "rgb:-"],
            stderr=subprocess.DEVNULL,
            timeout=3,
        )
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
        return 0
    return pixels.count(bytes.fromhex(color))


def check(binary, server, seen, work, embedded, load_images):
    profile = work / str(load_images)
    mailbox = profile / "mail"
    mailbox.mkdir(parents=True)
    (profile / "settings.json").write_text(
        '{"block_remote_images":false}' if load_images else '{"block_remote_images":true}'
    )
    base = f"http://127.0.0.1:{server.server_port}"
    msg = email.message.EmailMessage()
    msg["From"] = "Example <reader@example.test>"
    msg["To"] = "Tester <tester@example.test>"
    msg["Subject"] = "Sample image"
    msg.set_content(
        f'<style>@import url("{base}/external.css");</style>'
        f'<p>Sample image</p><img width="160" height="70" src="{base}/photo.png">'
        '<img width="160" height="70" src="cid:embedded@example.test">',
        subtype="html",
    )
    msg.add_related(embedded, maintype="image", subtype="png", cid="<embedded@example.test>",
                    filename="embedded.png", disposition="inline")
    path = mailbox / "sample.eml"
    path.write_bytes(msg.as_bytes())
    with (profile / "app.log").open("w+") as log:
        app = subprocess.Popen(
            [binary, "--mailbox", mailbox],
            stdout=log,
            stderr=subprocess.STDOUT,
            env=dict(os.environ, LETTERDESK_CONFIG_DIR=str(profile)),
        )
        try:
            window = subprocess.check_output(
                ["xdotool", "search", "--sync", "--onlyvisible", "--pid", str(app.pid), "--name", "^Parley$"],
                timeout=20,
                text=True,
            ).splitlines()[0]
            for _ in range(60):
                if image_pixels(window, "138c7b") >= 500 and (
                    not load_images or image_pixels(window, "e50071") >= 500
                ):
                    break
                time.sleep(0.1)
            else:
                raise AssertionError("预期的内嵌或远程图片没有绘制出来")
            if load_images:
                assert seen and set(seen) == {"/photo.png"}, seen
            else:
                time.sleep(1)
                assert image_pixels(window, "e50071") < 500 and not seen, seen
            assert app.poll() is None
        except Exception:
            log.seek(0)
            print(log.read())
            raise
        finally:
            app.terminate()
            app.wait(timeout=5)


def check_mailto(binary, work):
    mailbox = work / "mail"
    mailbox.mkdir()
    msg = email.message.EmailMessage()
    msg["From"] = "Dana <dana@example.test>"
    msg["To"] = "Lin <lin@example.test>"
    msg["Subject"] = "Native reader link"
    msg.set_content(
        '<a style="display:block;height:450px;padding:24px;font-size:28px" '
        'href="mailto:casey@example.test?subject=Review%20timing&amp;body=Hi%20Casey">Write to Casey</a>',
        subtype="html",
    )
    (mailbox / "sample.eml").write_bytes(msg.as_bytes())
    with (work / "mailto.log").open("w+") as log:
        app = subprocess.Popen(
            [binary, "--mailbox", mailbox, "--me", "lin@example.test"],
            stdout=log, stderr=subprocess.STDOUT,
            env=dict(os.environ, LETTERDESK_CONFIG_DIR=str(work / "mailto-config")),
        )
        try:
            window = subprocess.check_output(
                ["xdotool", "search", "--sync", "--onlyvisible", "--pid", str(app.pid), "--name", "^Parley$"],
                timeout=20, text=True,
            ).splitlines()[0]
            subprocess.run(["xdotool", "windowfocus", "--sync", window], check=True)
            db = mailbox / "new-drafts.sqlite3"
            for _ in range(8):
                time.sleep(0.5)
                subprocess.run(["xdotool", "mousemove", "--window", window, "480", "297",
                                "sleep", "0.1", "mousedown", "1", "sleep", "0.1", "mouseup", "1"], check=True)
                for _ in range(6):
                    time.sleep(0.1)
                    if db.is_file():
                        with sqlite3.connect(db) as drafts:
                            row = drafts.execute("SELECT recipient, subject, html FROM new_drafts").fetchone()
                        if row is not None:
                            assert row == ("casey@example.test", "Review timing", "<p>Hi Casey</p>"), row
                            assert app.poll() is None
                            return
            raise AssertionError("点击 mailto 后没有保存新邮件草稿")
        except Exception:
            log.seek(0)
            print(log.read())
            raise
        finally:
            app.terminate()
            app.wait(timeout=5)


def main():
    binary = Path(os.environ.get("BIN", "target/debug")) / "letterdesk-desktop"
    png = subprocess.check_output(["convert", "-size", "160x70", "xc:#e50071", "PNG24:-"])
    embedded = subprocess.check_output(["convert", "-size", "160x70", "xc:#138c7b", "PNG24:-"])
    seen = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append(self.path)
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.end_headers()
            self.wfile.write(png)

        def log_message(self, *_):
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            with tempfile.TemporaryDirectory() as work:
                check(binary, server, seen, Path(work), embedded, load_images=False)
                check(binary, server, seen, Path(work), embedded, load_images=True)
                check_mailto(binary, Path(work))
        finally:
            server.shutdown()
            thread.join()
    print("原生邮件正文通过内嵌图片、远程图片开关、样式表隔离和 mailto 测试")


if __name__ == "__main__":
    main()
