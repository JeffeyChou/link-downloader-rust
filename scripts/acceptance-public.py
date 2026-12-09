#!/usr/bin/env python3
"""Opt-in real-network acceptance. Never run implicitly in the offline test suite.

Browser-discovered public URLs are in tests/public-resources.json. Downloads run
sequentially with finite budgets. Raw records/artifacts stay in ignored work/.
Reported throughput is useful content / execute wall time, NOT wire bandwidth.
"""
from __future__ import annotations
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import threading
import time
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "sdk/python"))
from downloader import Client, DownloadError


def write_json(path, data):
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")
    temporary.replace(path)


class Observer:
    """Observe public events; receipt times are not server-side event timestamps."""
    def __init__(self, client):
        self.client = client
        self.stop = threading.Event()
        self.events = []
        self.errors = []
        self.cursor = 0
        self.thread = threading.Thread(target=self.run)

    def poll(self):
        before = time.perf_counter()
        page = self.client.call("events", after=self.cursor, limit=1000, timeout=5)
        after = time.perf_counter()
        self.events.extend({**event, "observed_monotonic": after, "poll_started": before}
                           for event in page["events"])
        self.cursor = page["cursor"]

    def run(self):
        while not self.stop.is_set():
            try:
                self.poll()
            except Exception as error:
                self.errors.append(type(error).__name__)
            self.stop.wait(0.1)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc_value, traceback):
        self.stop.set()
        self.thread.join()
        try:
            self.poll()
        except Exception as error:
            self.errors.append(type(error).__name__)


def verify_artifact(task, kind):
    artifact = task["artifacts"][0]
    path = Path(artifact["path"])
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    assert path.stat().st_size == artifact["size"]
    assert digest.hexdigest() == artifact["sha256"]
    checks = {"bytes": artifact["size"], "sha256": digest.hexdigest(), "local_hash_matches": True}
    checks["file"] = subprocess.check_output(["file", "-b", str(path)], text=True).strip()
    if kind in ("epub", "zip"):
        with zipfile.ZipFile(path) as archive:
            assert len(archive.infolist()) <= 20000
            assert sum(info.file_size for info in archive.infolist()) <= 256 << 20
            assert archive.testzip() is None
            checks["zip_members"] = len(archive.namelist())
            if kind == "epub":
                assert archive.read("mimetype").strip() == b"application/epub+zip"
    elif kind == "pdf":
        with path.open("rb") as source:
            assert source.read(5) == b"%PDF-"
            source.seek(max(0, artifact["size"] - 2048))
            assert b"%%EOF" in source.read()
        checks["pdf_header_eof"] = True
    elif kind in ("video", "audio", "image"):
        try:
            metadata = json.loads(subprocess.check_output(
                ["ffprobe", "-v", "error", "-show_format", "-show_streams", "-of", "json", str(path)],
                text=True, timeout=30))
        except (OSError, subprocess.SubprocessError, ValueError) as error:
            raise ValueError("ffprobe could not validate the artifact") from error
        assert metadata.get("streams")
        checks["streams"] = [{key: stream[key] for key in
                              ("codec_type", "codec_name", "width", "height", "sample_rate") if key in stream}
                             for stream in metadata["streams"]]
        if kind != "image":
            checks["duration_s"] = float(metadata["format"]["duration"])
            assert checks["duration_s"] > 0
    return checks


def exercise(client, case, directory, remaining, timeout):
    record = {"case": case, "calls": [], "started_utc": datetime.now(timezone.utc).isoformat()}
    started = time.perf_counter()

    def call(operation, **parameters):
        begin = time.perf_counter()
        try:
            data = client.call(operation, timeout=timeout, **parameters)
            record["calls"].append({"operation": operation, "seconds": time.perf_counter() - begin,
                                    "ok": True, "data": data})
            return data
        except DownloadError as error:
            record["calls"].append({"operation": operation, "seconds": time.perf_counter() - begin,
                                    "ok": False, "result": error.result})
            raise
        except subprocess.TimeoutExpired:
            record["calls"].append({"operation": operation, "seconds": time.perf_counter() - begin,
                                    "ok": False, "timeout": True})
            raise

    observer = None
    try:
        probe = call("probe", url=case["url"])
        record["initial_probe"] = probe
        if probe["entries"]:
            # Explicit acceptance policy: only the first entry, never implicit all.
            try:
                call("plan", id=probe["id"])
                record["collection_guard"] = "UNEXPECTED_SUCCESS"
            except DownloadError as error:
                record["collection_guard"] = error.error["code"]
            selected = probe["entries"][0]
            record["explicit_entry"] = selected
            probe = call("expand", id=probe["id"], entry=selected["id"])
        record["selected_probe"] = probe
        options = {"id": probe["id"], "output": str(directory / "output" / case["id"]),
                   "max_bytes": min(64 << 20, remaining), "connections": case.get("connections", 8),
                   "quality": "small"}
        if case.get("select_lowest_video"):
            candidates = [v for v in probe["variants"] if not v["audio_only"]
                          and (v.get("height") or 0) > 0
                          and (v["native_http"] or v.get("transport") == "hls")]
            options["variant"] = min(candidates, key=lambda v: v["height"])["id"]
            record["explicit_variant_policy"] = "lowest advertised supported video height"
        try:
            plan = call("plan", **options)
        except DownloadError as error:
            if error.error["code"] != "SIZE_UNKNOWN":
                raise
            options["allow_unknown"] = True
            record["explicit_unknown_size_opt_in"] = True
            plan = call("plan", **options)
        with Observer(client) as observer:
            task = call("execute", id=plan["id"])
        record["task"] = task
        record["flow_seconds"] = time.perf_counter() - started
        assert task["status"] == "completed"
        record["verification"] = verify_artifact(task, case["kind"])
        record["execute_seconds"] = next(c["seconds"] for c in record["calls"] if c["operation"] == "execute")
        record["useful_mib_per_s"] = record["verification"]["bytes"] / (1 << 20) / record["execute_seconds"]
        progress = call("progress", id=task["id"])
        record["input_bytes"] = progress["durable_bytes"]
        again = call("execute", id=plan["id"])
        record["idempotent_same_task"] = again["id"] == task["id"]
        record["idempotent_same_hash"] = again["artifacts"] == task["artifacts"]
        if case["kind"] == "image":
            record["preview"] = call("preview", id=probe["id"])
        # Poll timestamps bracket state visibility, not actual wire I/O.
        ids = set(task.get("children", [])) or {task["id"]}
        starts = [e["observed_monotonic"] for e in observer.events
                  if e["kind"] == "task" and e["id"] in ids and e["status"] == "downloading"]
        ends = [e["observed_monotonic"] for e in observer.events
                if e["kind"] == "task" and e["id"] in ids and e["status"] == "finalizing"]
        span = max(ends) - min(starts) if starts and ends else 0
        record["observed_input_stage_seconds"] = span if span > 0.2 else None
        record["status"] = "passed"
    except DownloadError as error:
        record["status"] = "post_download_check_failed" if "verification" in record else "download_error"
        record["error"] = error.result
    except subprocess.TimeoutExpired:
        record["status"] = "timed_out_checkpoint_requested"
    except Exception as error:
        record["status"] = "acceptance_check_failed"
        record["check_error"] = {"type": type(error).__name__, "message": str(error)}
    finally:
        record["total_seconds"] = time.perf_counter() - started
        if observer:
            record["observed_events"] = observer.events
            record["observer_errors"] = observer.errors
        write_json(directory / (case["id"] + ".json"), record)
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True, help="new evidence directory, normally under work/")
    parser.add_argument("--cases", nargs="*", help="subset of case IDs")
    parser.add_argument("--manifest", type=Path, default=ROOT / "tests/public-resources.json")
    parser.add_argument("--timeout", type=float, default=180)
    parser.add_argument("--max-input-mib", type=int, default=160)
    args = parser.parse_args()
    if not 0 < args.timeout <= 600 or not 1 <= args.max_input_mib <= 512:
        parser.error("timeout must be in (0,600] seconds and the durable-input budget in [1,512] MiB")
    directory = args.output.resolve()
    directory.mkdir(parents=True, exist_ok=False)
    if "DL_YTDLP" not in os.environ and (ROOT / ".venv/bin/yt-dlp").exists():
        os.environ["DL_YTDLP"] = str(ROOT / ".venv/bin/yt-dlp")
    client = Client(str(ROOT / "target/release/dl"), str(directory / "state"))
    try:
        manifest = json.loads(args.manifest.read_text())
    except (OSError, ValueError) as error:
        parser.error("Cannot read public-resource manifest: " + str(error))
    metadata = {"utc": datetime.now(timezone.utc).isoformat(), "platform": platform.platform(),
                "commit": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
                "binary_sha256": hashlib.sha256(Path(client.binary).read_bytes()).hexdigest(),
                "doctor": client.call("doctor"), "capabilities": client.call("capabilities"),
                "manifest": manifest,
                "poll_interval_s": 0.1, "per_case_input_cap": 64 << 20,
                "aggregate_durable_input_cap": args.max_input_mib << 20}
    write_json(directory / "environment.json", metadata)
    results = []
    used = 0
    for case in manifest["cases"]:
        if args.cases and case["id"] not in args.cases:
            continue
        remaining = (args.max_input_mib << 20) - used
        if remaining <= 0:
            break
        print(json.dumps({"starting": case["id"], "remaining_bytes": remaining}), flush=True)
        result = exercise(client, case, directory, remaining, args.timeout)
        # Include checkpoints of failed/paused tasks; media parents have child tasks.
        tasks = client.call("tasks", timeout=15)
        used = sum(client.call("progress", id=t["id"], timeout=15)["durable_bytes"]
                   for t in tasks if not t.get("children"))
        results.append(result)
        write_json(directory / "results.json", results)
        print(json.dumps({"finished": case["id"], "status": result["status"],
                          "seconds": round(result["total_seconds"], 3),
                          "mib_per_s": result.get("useful_mib_per_s"), "input_bytes_so_far": used,
                          "error": result.get("error", {}).get("error", {}).get("code")}), flush=True)
    print("Evidence: " + str(directory), flush=True)


if __name__ == "__main__":
    main()
