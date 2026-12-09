"""Real pseudo-terminal tests. No screenshot/vision claim is inferred from these."""
import functools
import json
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

    def copyfile(self, source, outputfile):
        try:
            if self.path.startswith('/slow.bin'):
                while True:
                    chunk = source.read(32768)
                    if not chunk:
                        return
                    outputfile.write(chunk)
                    time.sleep(0.08)
            else:
                super().copyfile(source, outputfile)
        except (BrokenPipeError, ConnectionResetError):
            pass  # Metadata probing and cancellation intentionally close bodies.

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

    def start(self, plain=False, empty=False, initial='image.png', default=False):
        env = {**os.environ, "TERM": "xterm-256color"}
        env.pop("NO_COLOR", None)
        if plain:
            env["NO_COLOR"] = "1"
        args = [BINARY, '--data', str(self.directory / 'state')]
        if not default:
            args += ['tui', '-o', str(self.directory / 'out')]
            if not empty:
                args += [self.url(initial)]
        self.captured = b''
        self.child = subprocess.Popen(args, stdin=self.slave, stdout=self.slave, stderr=self.slave, env=env, start_new_session=True, cwd=self.directory)

    def url(self, name):
        return f'http://127.0.0.1:{self.server.server_port}/{name}'

    def api(self, operation, /, **data):
        result = subprocess.run([BINARY, '--data', str(self.directory / 'state'), 'api', 'call', operation], input=json.dumps(data), capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stdout)
        return json.loads(result.stdout)['data']

    def line(self, text):
        os.write(self.master, text.encode() + b'\r')

    def wait_until(self, check):
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            ready, _, _ = select.select([self.master], [], [], 0.05)
            if ready:
                self.captured += os.read(self.master, 65536)
            if check():
                return
        self.fail(self.screen())

    def close_ui(self):
        child = self.child
        assert child is not None
        os.write(self.master, b'q')
        self.wait_until(lambda: child.poll() is not None)
        self.assertIn(child.returncode, [0, 130])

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
                elif part in ["\x1b[2J", "\x1b[?1049h"]:
                    cells = [[" "] * 100 for _ in range(24)]
                elif part[-1] == 'K' and 0 <= row < 24:
                    mode = part[2:-1] or '0'
                    if mode == '0':
                        cells[row][max(0, col):] = [' '] * max(0, 100 - col)
                    elif mode == '2':
                        cells[row] = [' '] * 100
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
        # Leaving a confirmation must not leave a hidden Enter-to-download action.
        os.write(self.master, b'\x1bOQ')  # F2
        self.wait_until(lambda: 'Durable jobs' in self.screen())
        os.write(self.master, b'\r')
        time.sleep(0.15)
        self.assertEqual(self.api('jobs'), [])
        self.assertFalse((self.directory / 'out/image.png').exists())
        os.write(self.master, b'\x1bOP')  # F1
        self.wait_until(lambda: 'Image preview' in self.screen())
        os.write(self.master, b'\r')
        self.wait_until(lambda: '┌Confirm plan' in self.screen())
        os.write(self.master, b"\r")
        self.expect(b"Completed")
        os.write(self.master, b"q")
        # Drain the final JSON too; waiting without reading can fill a PTY buffer.
        self.expect(b'"schema_version"')
        self.assertEqual(self.child.wait(timeout=5), 0)
        self.assertIn(b'"last_completed_result"', self.captured)
        self.assertIn(b'"status": "closed"', self.captured)
        self.assertEqual((self.directory / "out/image.png").read_bytes(), png())
        self.assertEqual(self.captured.count(b"\x1b[?1049h"), 1)

    def test_plain_preview_fallback(self):
        self.start(plain=True)
        assert self.child is not None
        self.expect(b"::::")
        self.assertNotIn("▀".encode(), self.captured)
        os.write(self.master, b"q")
        self.assertEqual(self.child.wait(timeout=5), 0)

    def test_default_workbench_multiple_links_and_unrelated_queue(self):
        """PTY integration checks wiring to the formally checked controller."""
        (self.directory / 'second.png').write_bytes(png())
        self.api('settings.set', output=str(self.directory / 'out'), max_bytes=1 << 20)
        probe = self.api('probe', url=self.url('image.png'))
        plan = self.api('plan', id=probe['id'], output=str(self.directory / 'unrelated'))
        untouched = self.api('job.submit', operation='execute', input={'id': plan['id']})
        self.start(default=True)
        self.expect(b'Welcome')
        self.assertEqual(self.api('job.get', id=untouched['id'])['status'], 'queued')
        self.line(self.url('image.png?token=PRIVATE_TUI_QUERY'))
        self.wait_until(lambda: 'Choose a format' in self.screen())
        os.write(self.master, b'\r')
        self.wait_until(lambda: '┌Confirm plan' in self.screen())
        self.assertFalse((self.directory / 'out/image.png').exists())
        os.write(self.master, b'\r')
        self.wait_until(lambda: (self.directory / 'out/image.png').exists())
        self.wait_until(lambda: 'Completed job' in self.screen())
        os.write(self.master, b'n')
        self.line(self.url('second.png'))
        self.wait_until(lambda: 'second.png' in self.screen() and 'Choose a format' in self.screen())
        os.write(self.master, b'\r')
        self.wait_until(lambda: '┌Confirm plan' in self.screen())
        os.write(self.master, b'\r')
        self.wait_until(lambda: (self.directory / 'out/second.png').exists())
        self.line('/history')
        self.wait_until(lambda: 'Persisted tasks' in self.screen())
        self.assertEqual(self.api('job.get', id=untouched['id'])['status'], 'queued')
        self.assertFalse((self.directory / 'unrelated/image.png').exists())
        self.assertNotIn(b'PRIVATE_TUI_QUERY', self.captured)
        self.close_ui()
        self.assertEqual(self.captured.count(b'\x1b[?1049h'), 1)
        self.assertEqual((self.directory / 'out/second.png').read_bytes(), png())
        recovered = self.api('jobs.recover')
        self.assertFalse(recovered['execution_started'])
        self.assertEqual(self.api('job.get', id=untouched['id'])['status'], 'queued')
        explicitly_run = self.api('job.run', id=untouched['id'])
        self.assertEqual(explicitly_run['status'], 'completed')
        self.assertEqual((self.directory / 'unrelated/image.png').read_bytes(), png())

    def test_close_preserves_queue_and_restart_requires_confirmation(self):
        (self.directory / 'slow.bin').write_bytes(b'x' * (2 << 20))
        self.start(initial='slow.bin')
        self.wait_until(lambda: 'Choose a format' in self.screen())
        os.write(self.master, b'\r')
        self.wait_until(lambda: '┌Confirm plan' in self.screen())
        os.write(self.master, b'\r')
        self.wait_until(lambda: any(j['status'] == 'running' for j in self.api('jobs')))
        os.write(self.master, b'n')
        self.line(self.url('image.png'))
        self.wait_until(lambda: 'image.png' in self.screen() and 'Choose a format' in self.screen())
        os.write(self.master, b'\r')
        self.wait_until(lambda: '┌Confirm plan' in self.screen())
        os.write(self.master, b'\r')
        self.wait_until(lambda: any(j['status'] == 'queued' for j in self.api('jobs')))
        queued = next(j for j in self.api('jobs') if j['status'] == 'queued')
        self.close_ui()
        self.assertEqual(self.api('job.get', id=queued['id'])['status'], 'queued')
        self.assertFalse((self.directory / 'out/image.png').exists())
        self.start(empty=True)
        self.expect(b'Welcome')
        self.line('/jobs')
        self.wait_until(lambda: 'Durable jobs' in self.screen())
        self.assertEqual(self.api('job.get', id=queued['id'])['status'], 'queued')
        self.line('/retry ' + queued['id'])
        self.wait_until(lambda: 'Confirm action' in self.screen())
        self.assertFalse((self.directory / 'out/image.png').exists())
        os.write(self.master, b'\r')
        self.wait_until(lambda: self.api('job.get', id=queued['id'])['status'] == 'completed')
        self.close_ui()
        self.assertEqual((self.directory / 'out/image.png').read_bytes(), png())

    def test_scoped_account_file_import_and_confirmed_clear(self):
        secret = 'PRIVATE_TUI_COOKIE'
        cookie = self.directory / 'cookies.json'
        cookie.write_text(json.dumps([{'name': 'session', 'value': secret, 'domain': 'www.douyin.com'}]))
        cookie.chmod(0o600)
        self.start(empty=True)
        self.expect(b'Welcome')
        self.line('/import douyin')
        self.wait_until(lambda: 'Cookie FILE path' in self.screen())
        self.line(str(cookie))
        self.wait_until(lambda: 'Scoped session imported' in self.screen())
        self.assertEqual(self.api('account.status', site='douyin')['stored_cookies'], 1)
        self.line('/clear douyin')
        self.wait_until(lambda: 'Confirm action' in self.screen())
        self.assertEqual(self.api('account.status', site='douyin')['stored_cookies'], 1)
        os.write(self.master, b'\r')
        self.wait_until(lambda: self.api('account.status', site='douyin')['stored_cookies'] == 0)
        self.assertNotIn(secret.encode(), self.captured)
        self.close_ui()

if __name__ == "__main__":
    unittest.main()
