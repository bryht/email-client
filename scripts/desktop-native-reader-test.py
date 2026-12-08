#!/usr/bin/env python3
"""用真实 Native 窗口验证来信资源策略。运行前编译 native，然后在 Xvfb 下执行。"""

import email.message
import http.server
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time


def image_pixels(window):
    pixels = subprocess.check_output(
        ["import", "-window", window, "-depth", "8", "rgb:-"],
        stderr=subprocess.DEVNULL,
    )
    return pixels.count(bytes.fromhex("e50071"))


def check(binary, server, seen, work, load_images):
    profile = work / str(load_images)
    profile.mkdir()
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
        f'<p>Sample image</p><img width="160" height="70" src="{base}/photo.png">',
        subtype="html",
    )
    path = profile / "sample.eml"
    path.write_bytes(msg.as_bytes())
    with (profile / "app.log").open("w+") as log:
        app = subprocess.Popen(
            [binary, "--email", path],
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
            if load_images:
                for _ in range(60):
                    if image_pixels(window) >= 500:
                        break
                    time.sleep(0.1)
                else:
                    raise AssertionError("远程图片没有绘制出来")
                assert seen and set(seen) == {"/photo.png"}, seen
            else:
                time.sleep(1)
                assert image_pixels(window) < 500 and not seen, seen
            assert app.poll() is None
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
                check(binary, server, seen, Path(work), load_images=False)
                check(binary, server, seen, Path(work), load_images=True)
        finally:
            server.shutdown()
            thread.join()
    print("原生邮件正文通过远程图片开关和样式表隔离测试")


if __name__ == "__main__":
    main()
