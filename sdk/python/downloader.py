"""Thin stdlib client. The Rust CLI owns all business logic and state."""
from __future__ import annotations
import json
import os
from pathlib import Path
import signal
import subprocess

class DownloadError(RuntimeError):
    def __init__(self, result: dict):
        self.result = result
        self.error = result.get("error", {})
        super().__init__(f"{self.error.get('code', 'TRANSPORT_ERROR')}: {self.error.get('message', 'download failed')}")

class Client:
    def __init__(self, binary: str = "dl", data: str | None = None):
        self.binary = binary
        self.data = data

    @classmethod
    def from_workspace(cls, directory: str | Path = ".") -> Client:
        try:
            env = json.loads((Path(directory) / "environment.json").read_text())
            return cls(env["binary"], env["data"])
        except (OSError, ValueError, KeyError, TypeError) as exc:
            raise DownloadError({"error": {"code": "WORKSPACE_INVALID", "message": "Workspace environment is missing or invalid"}}) from exc

    def call(self, operation: str, *, timeout: float | None = None, **parameters):
        args = [self.binary, "api", "call", operation, "--input", "-"]
        if self.data is not None:
            args += ["--data", self.data]
        try:
            process = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                       stderr=subprocess.PIPE, text=True,
                                       start_new_session=os.name == "posix")
        except OSError as exc:
            raise DownloadError({"error": {"code": "TRANSPORT_ERROR", "message": "Could not start downloader executable"}}) from exc
        with process as child:
            try:
                stdout, _stderr = child.communicate(json.dumps(parameters), timeout=timeout)
            except (KeyboardInterrupt, subprocess.TimeoutExpired):
                if os.name == "posix":
                    child.send_signal(signal.SIGINT)
                else:
                    child.terminate()
                try:
                    child.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.communicate()
                raise
        try:
            result = json.loads(stdout)
        except json.JSONDecodeError as exc:
            raise DownloadError({"error": {"code": "TRANSPORT_ERROR", "message": "CLI did not return JSON", "exit_code": child.returncode}}) from exc
        if child.returncode != 0 or "error" in result:
            raise DownloadError(result)
        return result["data"]

    def download(self, url: str, **options):
        return self.call("download", url=url, **options)

    def probe(self, url: str):
        return self.call("probe", url=url)

    def plan(self, probe_id: str, **options):
        return self.call("plan", id=probe_id, **options)

    def execute(self, plan_id: str):
        return self.call("execute", id=plan_id)

    def resume(self, task_id: str):
        return self.call("resume", id=task_id)

    def refresh(self, task_id: str):
        return self.call("source.refresh", id=task_id)

    def replace_source(self, task_id: str, source: dict):
        return self.call("source.replace", id=task_id, source=source)
