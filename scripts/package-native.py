"""Smoke test the tagged native CLI and package it with its license."""
import json
import os
import platform
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile
from pathlib import Path


def check_pairing(exe, source):
    # Exercise the shipped binary without touching any real profile or downloads.
    with tempfile.TemporaryDirectory() as temp:
        home = Path(temp)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]

        def control(action, profile=home, expected_error=None):
            print(f"Checking gopeed {action}", flush=True)
            # A detached Windows process may inherit an open pipe handle.
            # Wait only for the command, never for EOF from its descendants.
            with tempfile.TemporaryFile() as output:
                result = subprocess.run(
                    [exe, "--data", profile, "gopeed", action, "--port", str(port)],
                    timeout=30,
                    stdin=subprocess.DEVNULL,
                    stdout=output,
                    stderr=subprocess.DEVNULL,
                    check=False,
                )
                output.seek(0)
                response = json.load(output)
            if expected_error:
                if not result.returncode or response["error"]["code"] != expected_error:
                    raise RuntimeError(f"Expected {expected_error} for another profile")
                return
            if result.returncode:
                error = response.get("error", {})
                raise RuntimeError(
                    f"gopeed {action} failed: {error.get('stage')} {error.get('code')}"
                )
            return response["data"]

        setup = control("setup")
        try:
            if not control("status")["running"]:
                raise RuntimeError("Companion did not start")
            if control("setup")["extension_folder"] != setup["extension_folder"]:
                raise RuntimeError("Repeated setup did not reuse the same pairing")
            control("setup", home / "other", "PORT_IN_USE")
            paired = Path(setup["extension_folder"])
            original = source / "gopeed/dl-bridge"
            for filename in ("index.js", "discover.js"):
                if (paired / filename).read_bytes() != (original / filename).read_bytes():
                    raise RuntimeError("Embedded extension differs from tagged scripts")
            manifest = json.loads((original / "manifest.json").read_bytes())
            defaults = {"token": (home / "serve-token").read_text().strip(),
                        "endpoint": f"http://127.0.0.1:{port}"}
            for setting in manifest["settings"]:
                if setting["name"] in defaults:
                    setting["value"] = defaults[setting["name"]]
            if json.loads((paired / "manifest.json").read_bytes()) != manifest:
                raise RuntimeError("Paired manifest differs from the tagged extension")
        finally:
            control("stop")
            for _ in range(50):
                time.sleep(0.1)
                if not control("status")["running"]:
                    break
            else:
                raise RuntimeError("Companion did not stop")


def main():
    source = Path(sys.argv[1]).resolve()
    tag, target = sys.argv[2:4]
    version = json.loads((source / "gopeed/dl-bridge/manifest.json").read_bytes())["version"]
    if tag != "dl-bridge-v" + version:
        raise ValueError("Extension version does not match the tag")
    system = {"darwin": "macos", "linux": "linux", "win32": "windows"}[sys.platform]
    arch = {"arm64": "arm64", "aarch64": "arm64", "amd64": "x64",
            "x86_64": "x64"}[platform.machine().lower()]
    if target != f"{system}-{arch}":
        raise ValueError("Runner does not match the requested native target")
    name = f"dl-bridge-{version}-{target}"
    exe = source / "target/release" / ("dl.exe" if os.name == "nt" else "dl")
    check_pairing(exe, source)
    command = r".\dl.exe" if os.name == "nt" else "./dl"
    guide = f"""Gopeed dl-bridge {version} ({target}) | GPL-3.0-only
Open a terminal in this folder. 在解压后的目录中打开终端。

{command} doctor
{command} gopeed setup

In Gopeed Desktop, install from the printed extension_folder directory.
在 Gopeed 桌面版的扩展页，从输出的 extension_folder 文件夹安装。
Keep that paired folder private. 配对目录包含私有令牌，请勿分享。
For video extraction and merging install yt-dlp and ffmpeg as needed.
视频解析与合并按需安装 yt-dlp 和 ffmpeg。

{command} gopeed status
{command} gopeed stop

Source / 对应源码   https://github.com/JeffeyChou/link-downloader-rust/tree/{tag}
Guide / 使用指南   https://github.com/JeffeyChou/link-downloader-rust
"""
    output = Path("dist")
    output.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        readme = Path(temp) / "START.txt"
        readme.write_text(guide, encoding="utf-8")
        files = (exe, source / "LICENSE", readme)
        if os.name == "nt":
            with zipfile.ZipFile(output / f"{name}.zip", "x", zipfile.ZIP_DEFLATED) as archive:
                for f in files:
                    archive.write(f, f"{name}/{f.name}")
        else:
            with tarfile.open(output / f"{name}.tar.gz", "x:gz") as archive:
                for f in files:
                    archive.add(f, f"{name}/{f.name}")
    print(f"Verified local pairing and packaged {name}")


if __name__ == "__main__":
    main()
