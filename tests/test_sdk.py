import functools
import http.server
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "sdk" / "python"))
from downloader import Client, DownloadError  # noqa: E402


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass


class SDKTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="dl-sdk-")
        self.directory = Path(self.temp.name)
        self.payload = b"Rust SDK fixture\n" * 1024
        (self.directory / "file.bin").write_bytes(self.payload)
        handler = functools.partial(QuietHandler, directory=self.temp.name)
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.client = Client(str(ROOT / "target" / "debug" / "dl"), str(self.directory / "state"))
        self.url = f"http://127.0.0.1:{self.server.server_port}/file.bin"

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()
        self.temp.cleanup()

    def test_frozen_plan_is_idempotent(self):
        probe = self.client.probe(self.url)
        plan = self.client.plan(probe["id"], output=str(self.directory / "out"))
        self.assertIsNone(plan["task_id"])
        first = self.client.execute(plan["id"])
        second = self.client.execute(plan["id"])
        self.assertEqual(first["id"], second["id"])
        self.assertEqual(Path(first["path"]).read_bytes(), self.payload)
        bound = self.client.call("plan.get", id=plan["id"])
        self.assertEqual(bound["task_id"], first["id"])

    def test_strict_errors_and_generic_registration(self):
        probe = self.client.call("source.register", source={"url": self.url, "name": "custom.bin"})
        self.assertEqual(probe["name"], "custom.bin")
        with self.assertRaises(DownloadError) as caught:
            self.client.call("download", url=self.url, max_byte=1)
        self.assertEqual(caught.exception.error["code"], "INVALID_ARGUMENT")
        self.assertNotIn(self.url, json.dumps(caught.exception.result))

    def test_workspace_sdk_and_example(self):
        directory = self.directory / "workspace"
        self.client.call("workspace.init", path=str(directory))
        generated = Client.from_workspace(directory)
        self.assertEqual(generated.call("capabilities")["implementation"], "rust-native")
        result = subprocess.run([sys.executable, str(directory / "tools" / "select_small.py"), self.url, "--workspace", str(directory), "--output", str(directory / "artifacts")], capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["status"], "completed")
        with self.assertRaises(DownloadError) as caught:
            self.client.call("workspace.init", path=str(directory))
        self.assertEqual(caught.exception.error["code"], "OUTPUT_EXISTS")


if __name__ == "__main__":
    unittest.main()
