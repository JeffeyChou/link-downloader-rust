"""Smoke test the tagged native CLI and package it with its license."""
import hashlib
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


def check_pairing(exe, source, launcher):
    # Exercise the shipped binary without touching any real profile or downloads.
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        home = root / "profile 1"
        env = dict(os.environ, HOME=temp, XDG_CONFIG_HOME=temp, APPDATA=temp,
                   DL_HOME=str(home))
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]

        def control(action, profile=home, expected_error=None, extra=()):
            print(f"Checking gopeed {action}", flush=True)
            # A detached Windows process may inherit an open pipe handle.
            # Wait only for the command, never for EOF from its descendants.
            with tempfile.TemporaryFile() as output:
                result = subprocess.run(
                    [exe, "--json", "--data", profile, "gopeed", action,
                     "--port", str(port), *extra],
                    env=env,
                    timeout=30,
                    stdin=subprocess.DEVNULL,
                    stdout=output,
                    stderr=subprocess.DEVNULL,
                    check=False,
                )
                output.seek(0)
                raw = output.read()
                if (home / "serve-token").read_bytes().strip() in raw:
                    raise RuntimeError("Command leaked private pairing data")
                response = json.loads(raw)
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

        if launcher:
            # Exercise the actual launcher without involving the runner's desktop.
            args = [launcher, "--no-open", "--port", str(port)]
            if os.name == "nt":
                args = ["cmd.exe", "/d", "/c", *args]
            subprocess.run(args, check=True, cwd=root, env=env, timeout=30,
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        setup = control("setup")
        try:
            if launcher:
                installed = control("install", extra=["--no-open", "--at-login"])
                if installed.get("startup_error"):
                    raise RuntimeError("Could not register startup in a temporary profile")
                item = Path(installed["login_item"])
                companion = Path(installed["companion"])
                if not item.is_relative_to(root) or not item.is_file():
                    raise RuntimeError("Missing private login item")
                if not companion.is_relative_to(home) or not companion.is_file():
                    raise RuntimeError("Missing installed companion")
                if hashlib.sha256(companion.read_bytes()).digest() != hashlib.sha256(exe.read_bytes()).digest():
                    raise RuntimeError("Installed companion differs from source")
                if installed["open_requested"] or not installed["reused_running"]:
                    raise RuntimeError("Unexpected desktop request or service restart")
                repeated = control("install", extra=["--no-open", "--at-login"])
                if repeated.get("startup_error"):
                    code = repeated["startup_error"]["code"]
                    raise RuntimeError(f"Login item could not be reused ({code})")
                if not item.samefile(repeated["login_item"]):
                    raise RuntimeError("Repeated login registration changed the path")
                if sys.platform == "darwin":
                    subprocess.run(["plutil", "-lint", item], check=True)
                if sys.platform == "linux" and "Exec=" not in item.read_text():
                    raise RuntimeError("Missing XDG startup command")
                control("disable-autostart")
                if item.exists():
                    raise RuntimeError("Login item was not removed")
                control("disable-autostart")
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
            if (source / "scripts/desktop").is_dir():
                control("uninstall", expected_error="BRIDGE_RUNNING")
                upgraded = control("install", extra=["--replace", "--no-open", "--at-login"])
                if upgraded.get("reused_running") or upgraded.get("startup_error"):
                    raise RuntimeError("Could not replace the companion")
                sentinel = home / "keep.part"
                sentinel.write_bytes(b"partial")
                removed = control("uninstall", extra=["--stop"])
                if removed["retained"] or companion.exists() or paired.exists() or item.exists():
                    raise RuntimeError("Managed installation was not removed")
                if sentinel.read_bytes() != b"partial" or not (home / "state.sqlite3").exists():
                    raise RuntimeError("Uninstall modified user data")
                control("uninstall")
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
    command = r".\dl.exe" if os.name == "nt" else "./dl"
    launcher = None
    quick = ""
    # Older release tags have no launcher or install subcommand.
    launchers = source / "scripts/launchers"
    if launchers.is_dir():
        name_in_archive = {"darwin": "Install.command", "win32": "Install.cmd",
                           "linux": "install.sh"}[sys.platform]
        first_step = "./install.sh" if system == "linux" else f"Double-click / 双击 {name_in_archive}"
        quick = f"""Gopeed Desktop 2.0
{first_step}
Type y for startup at sign-in. 输入 y 可启用登录自启。
Check for dl bridge in Gopeed, then paste a link.
在 Gopeed 中看到 dl bridge 后即可粘贴链接。
If upgrading, finish downloads and stop the old service first.
升级前先等下载结束并停止旧服务。

Manual setup / 手动安装
"""
    if (source / "scripts/desktop").is_dir():
        quick = quick.replace("Gopeed Desktop 2.0", """The launcher installs missing Gopeed, yt-dlp and FFmpeg.
启动器自动安装缺少的 Gopeed、yt-dlp 和 FFmpeg。""")
        quick += f"""{command} gopeed update --check
{command} gopeed update
{command} gopeed uninstall --stop
"""
    guide = f"""Gopeed dl-bridge {version} ({target}) | GPL-3.0-only
{quick}Open a terminal in this folder. 在解压后的目录中打开终端。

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
        if launchers.is_dir():
            launcher = Path(temp) / name_in_archive
            original = launchers / ("Install.cmd" if os.name == "nt" else "install.sh")
            with launcher.open("w", encoding="utf-8", newline="\r\n" if os.name == "nt" else "\n") as f:
                f.write(original.read_text(encoding="utf-8"))
            launcher.chmod(0o755)
            (launcher.parent / exe.name).write_bytes(exe.read_bytes())
            (launcher.parent / exe.name).chmod(0o755)
            files += (launcher,)
        check_pairing(exe, source, launcher)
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
