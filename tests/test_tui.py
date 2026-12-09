"""Real pseudo-terminal tests. No screenshot/vision claim is inferred from these."""
import functools
import http.server
import os
from pathlib import Path
import select
import re
import struct
import subprocess
import tempfile
import threading
import time
import unittest
import zlib
if os.name == "posix":
    import fcntl
    import pty
    import termios

ROOT = Path(__file__).resolve().parents[1]
BINARY = os.environ.get("DL_TEST_BINARY") or str(ROOT / "target/debug/dl")

def png():
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = b"".join(b"\0" + bytes([255, 0, 0] if y < 2 else [0, 0, 255]) * 8 for y in range(4))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 8, 4, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")

class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

@unittest.skipUnless(os.name == "posix", "requires POSIX pseudo-terminal")
class TUITests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="dl-tui-")
        self.directory = Path(self.temp.name)
        (self.directory / "image.png").write_bytes(png())
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(QuietHandler, directory=self.temp.name))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.master, self.slave = pty.openpty()
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 100, 0, 0))
        self.child = None
        self.captured = b""

    def tearDown(self):
        if self.child is not None and self.child.poll() is None:
            self.child.terminate()
            try:
                self.child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.child.kill()
                self.child.wait()
        os.close(self.master)
        os.close(self.slave)
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()
        self.temp.cleanup()

    def start(self, plain=False):
        env = {**os.environ, "TERM": "xterm-256color"}
        env.pop("NO_COLOR", None)
        if plain:
            env["NO_COLOR"] = "1"
        self.child = subprocess.Popen([BINARY, "tui", f"http://127.0.0.1:{self.server.server_port}/image.png", "--data", str(self.directory / "state"), "-o", str(self.directory / "out")], stdin=self.slave, stdout=self.slave, stderr=self.slave, env=env, start_new_session=True)

    def screen(self):
        # Ratatui emits cell diffs, so words need not be contiguous in raw output.
        cells = [[" "] * 100 for _ in range(24)]
        row = col = 0
        for part in re.findall(r"\x1b\[[0-9;?]*[ -/]*[@-~]|[^\x1b]+", self.captured.decode("utf-8", errors="replace")):
            if part.startswith("\x1b["):
                if part[-1] in "Hf":
                    values = part[2:-1].split(";")
                    row = int(values[0] or "1") - 1
                    col = int(values[1] or "1") - 1 if len(values) > 1 else 0
                elif part == "\x1b[2J":
                    cells = [[" "] * 100 for _ in range(24)]
                continue
            for char in part:
                if char == "\r":
                    col = 0
                elif char == "\n":
                    row += 1
                elif 0 <= row < 24 and 0 <= col < 100:
                    cells[row][col] = char
                    col += 1
        return "\n".join("".join(line) for line in cells)

    def expect(self, token):
        assert self.child is not None
        deadline = time.monotonic() + 10
        while token not in self.captured and token.decode() not in self.screen() and time.monotonic() < deadline:
            ready, _, _ = select.select([self.master], [], [], 0.1)
            if ready:
                self.captured += os.read(self.master, 65536)
            if self.child.poll() is not None:
                break
        self.assertTrue(token in self.captured or token.decode() in self.screen(), self.screen())

    def test_image_plan_and_download_in_one_terminal_session(self):
        self.start()
        assert self.child is not None
        self.expect("▀".encode())
        self.assertFalse((self.directory / "out/image.png").exists())
        os.write(self.master, b"\r")
        self.expect(b"Confirm plan")
        self.assertFalse((self.directory / "out/image.png").exists())
        os.write(self.master, b"\r")
        self.expect(b"Completed")
        os.write(self.master, b"q")
        # Drain the final JSON too; waiting without reading can fill a PTY buffer.
        self.expect(b'"schema_version"')
        self.assertEqual(self.child.wait(timeout=5), 0)
        self.assertEqual((self.directory / "out/image.png").read_bytes(), png())
        self.assertEqual(self.captured.count(b"\x1b[?1049h"), 1)

    def test_plain_preview_fallback(self):
        self.start(plain=True)
        assert self.child is not None
        self.expect(b"::::")
        self.assertNotIn("▀".encode(), self.captured)
        os.write(self.master, b"q")
        self.assertEqual(self.child.wait(timeout=5), 0)

if __name__ == "__main__":
    unittest.main()
