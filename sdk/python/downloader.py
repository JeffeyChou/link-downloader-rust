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

def _force_stop(child):
    if child.poll() is not None:
        return
    if os.name == "nt":
        try:
            subprocess.run(["taskkill", "/PID", str(child.pid), "/T", "/F"], capture_output=True, timeout=10, check=False)
        except (OSError, subprocess.TimeoutExpired):
            pass
    try:
        child.kill()
    except ProcessLookupError:
        pass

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

    def call(self, operation: str, /, *, timeout: float | None = None, **parameters):
        args = [self.binary, "api", "call", operation, "--input", "-"]
        if self.data is not None:
            args += ["--data", self.data]
        try:
            process = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                       stderr=subprocess.PIPE, text=True,
                                       start_new_session=os.name == "posix",
                                       creationflags=getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0) if os.name == "nt" else 0)
        except OSError as exc:
            raise DownloadError({"error": {"code": "TRANSPORT_ERROR", "message": "Could not start downloader executable"}}) from exc
        with process as child:
            try:
                stdout, _stderr = child.communicate(json.dumps(parameters), timeout=timeout)
            except (KeyboardInterrupt, subprocess.TimeoutExpired):
                try:
                    if os.name == "posix":
                        child.send_signal(signal.SIGINT)
                    else:
                        child.send_signal(getattr(signal, "CTRL_BREAK_EVENT", signal.SIGTERM))
                except OSError:
                    _force_stop(child)
                try:
                    child.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    _force_stop(child)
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

    def submit(self, operation: str, parameters: dict, request_key: str | None = None):
        return self.call("job.submit", operation=operation, input=parameters, request_key=request_key)

    def events(self, after: int = 0, limit: int = 100):
        return self.call("events", after=after, limit=limit)

    def job(self, job_id: str):
        return self.call("job.get", id=job_id)

    def cancel_job(self, job_id: str):
        return self.call("job.cancel", id=job_id)

    def retry_job(self, job_id: str):
        return self.call("job.retry", id=job_id)

    def pan_list(self, url: str, *, password: str = "", parent: str = "0"):
        return self.call("pan.list", url=url, password=password, parent=parent)

    def pan_download(self, share: dict, file_id: str, *, allow_save: bool = False,
                     destination: str = "0", **options):
        return self.call("pan.download", share=share, file_id=file_id, allow_save=allow_save,
                         destination=destination, options=options)

    def account_list(self, site: str = "quark"):
        return self.call("account.list", site=site)

    def account_use(self, account: str, site: str = "quark"):
        return self.call("account.use", site=site, account=account)

    def account_check(self, site: str = "quark", **selection):
        return self.call("account.check", site=site, **selection)

    def account_login(self, site: str, **selection):
        """Discover local login commands for the selected profile."""
        return self.call("account.login", site=site, **selection)

    def account_status(self, site: str, **selection):
        return self.call("account.status", site=site, **selection)

    def account_import(self, site: str, cookies: list, **selection):
        return self.call("account.import", site=site, cookies=cookies, **selection)

    def account_clear(self, site: str, **selection):
        return self.call("account.clear", site=site, **selection)

    def refresh(self, task_id: str):
        return self.call("source.refresh", id=task_id)

    def replace_source(self, task_id: str, source: dict):
        return self.call("source.replace", id=task_id, source=source)
