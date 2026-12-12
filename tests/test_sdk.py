import functools
import http.server
import json
import os
import time
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[1]
BINARY = os.environ.get("DL_TEST_BINARY") or str(ROOT / "target" / "debug" / ("dl.exe" if os.name == "nt" else "dl"))
sys.path.insert(0, str(ROOT / "sdk" / "python"))
from downloader import Client, DownloadError  # noqa: E402


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass


class SlowHandler(QuietHandler):
    def copyfile(self, source, outputfile):
        try:
            while chunk := source.read(65536):
                outputfile.write(chunk)
                time.sleep(0.15)
        except (BrokenPipeError, ConnectionResetError):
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
        self.client = Client(BINARY, str(self.directory / "state"))
        self.url = f"http://127.0.0.1:{self.server.server_port}/file.bin"

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join()
        self.temp.cleanup()

    def slow_url(self):
        (self.directory / "slow.bin").write_bytes(b"x" * (4 << 20))
        self.server.RequestHandlerClass = functools.partial(SlowHandler, directory=self.temp.name)
        return f"http://127.0.0.1:{self.server.server_port}/slow.bin"

    @unittest.skipUnless(os.name == "posix", "POSIX signal qualification")
    def test_sdk_timeout_checkpoints_before_raising(self):
        # Keep first-use SQLite initialization outside the timeout. The fixture
        # takes over nine seconds, leaving room for startup on busy CI runners.
        self.assertEqual(self.client.call("tasks"), [])
        with self.assertRaises(subprocess.TimeoutExpired):
            self.client.download(self.slow_url(), output=str(self.directory / "out"), timeout=3)
        tasks = self.client.call("tasks")
        self.assertEqual(len(tasks), 1)
        self.assertEqual(tasks[0]["status"], "paused")

    @unittest.skipUnless(os.name == "posix", "POSIX SIGTERM qualification")
    def test_sigterm_is_graceful(self):
        args = [self.client.binary, "--json", "get", self.slow_url(), "--data", str(self.directory / "state"), "-o", str(self.directory / "out")]
        with subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as child:
            deadline = time.monotonic() + 3
            while time.monotonic() < deadline:
                tasks = self.client.call("tasks")
                if tasks and tasks[0]["status"] == "downloading":
                    break
                time.sleep(0.02)
            child.terminate()
            stdout, stderr = child.communicate(timeout=10)
            self.assertEqual(child.returncode, 130, stdout + stderr)
            self.assertEqual(json.loads(stdout)["error"]["code"], "CANCELLED")
            self.assertEqual(self.client.call("tasks")[0]["status"], "paused")

    def test_explicit_worker_and_job_sdk(self):
        parameters = {"url": self.url, "output": str(self.directory / "out")}
        job = self.client.submit("download", parameters, request_key="once")
        self.assertEqual(job["status"], "queued")
        self.assertEqual(self.client.call("tasks"), [])
        worker = subprocess.run([self.client.binary, "worker", "--once", "--data", str(self.directory / "state")], capture_output=True, text=True, check=True, timeout=10)
        self.assertEqual(json.loads(worker.stdout)["data"]["processed"], 1)
        done = self.client.job(job["id"])
        self.assertEqual(done["status"], "completed")
        self.assertEqual(Path(done["result"]["data"]["path"]).read_bytes(), self.payload)
        self.assertNotIn(self.url, json.dumps(done))
        self.assertEqual(self.client.submit("download", parameters, request_key="once")["id"], job["id"])
        self.assertIsNone(self.client.call("jobs", limit=1)[0]["result"])
        events = self.client.events()
        self.assertTrue(any(e["id"] == job["id"] and e["status"] == "completed" for e in events["events"]))
        self.assertEqual(self.client.events(after=events["cursor"])["events"], [])
        cli = subprocess.run([self.client.binary, "events", "--data", str(self.directory / "state"), "--after", str(events["cursor"])], capture_output=True, text=True, check=True)
        self.assertEqual(json.loads(cli.stdout)["data"]["cursor"], events["cursor"])

    def test_scoped_accounts_and_schema(self):
        login = self.client.account_login("wechat")
        self.assertEqual(login["authentication"], "not_checked")
        self.assertEqual(login["stored_cookies"], 0)
        cookie = {"name": "session", "value": "PRIVATE_ACCOUNT_FIXTURE", "domain": ".xiaohongshu.com", "httpOnly": True}
        imported = self.client.account_import("xiaohongshu", [cookie])
        self.assertNotIn(cookie["value"], json.dumps(imported))
        self.assertEqual(self.client.account_status("xiaohongshu")["stored_cookies"], 1)
        self.assertEqual(self.client.account_status("douyin")["stored_cookies"], 0)
        with self.assertRaises(DownloadError) as caught:
            self.client.account_import("wechat", [cookie])
        self.assertEqual(caught.exception.error["code"], "COOKIE_SCOPE")
        self.assertNotIn(cookie["value"], json.dumps(caught.exception.result))
        with self.assertRaises(DownloadError) as malformed:
            self.client.account_import("xiaohongshu", [{**cookie, "expires": cookie["value"]}])
        self.assertNotIn(cookie["value"], json.dumps(malformed.exception.result))
        self.assertEqual(self.client.account_clear("xiaohongshu")["stored_cookies"], 0)
        command = [self.client.binary, "--data", str(self.directory / "state"), "account", "status", "wechat"]
        result = subprocess.run(command, capture_output=True, text=True, check=True)
        self.assertEqual(json.loads(result.stdout)["data"]["stored_cookies"], 0)
        schema = json.loads(subprocess.run([self.client.binary, "api", "describe"], capture_output=True, text=True, check=True).stdout)["data"]["schemas"]
        self.assertEqual(schema["options"]["properties"]["connections"]["minimum"], 1)
        self.assertEqual(schema["options"]["properties"]["connections"]["maximum"], 32)
        self.assertEqual(schema["options"]["properties"]["max_bytes"]["minimum"], 1)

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

    def test_workspace_resolves_relative_state_at_creation(self):
        result = subprocess.run([self.client.binary, "workspace", "init", "workspace", "--data", "relative-state"], cwd=self.directory, capture_output=True, text=True, check=True)
        self.assertEqual(json.loads(result.stdout)["status"], "ok")
        env = json.loads((self.directory / "workspace/environment.json").read_text())
        self.assertTrue(Path(env["data"]).is_absolute())
        self.assertEqual(Path(env["data"]).resolve(), (self.directory / "relative-state").resolve())
        Client.from_workspace(self.directory / "workspace").probe(self.url)
        self.assertFalse((self.directory / "workspace/relative-state").exists())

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
