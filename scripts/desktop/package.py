"""Build native installers from an already tested tagged binary. No provider data."""
import json
import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def mac(root, source, exe, dest, version):
    volume = root / "volume"
    app = volume / "Link Downloader.app"
    contents = app / "Contents"
    for directory in ["MacOS", "Helpers", "Resources"]:
        (contents / directory).mkdir(parents=True)
    binary = contents / "MacOS/LinkDownloader"
    shutil.copy2(exe, contents / "Helpers/dl")
    shutil.copyfile(source / "LICENSE", contents / "Resources/LICENSE")
    (contents / "Info.plist").write_bytes(plistlib.dumps(dict(
        CFBundleIdentifier="io.github.jeffeychou.link-downloader",
        CFBundleName="Link Downloader", CFBundlePackageType="APPL",
        CFBundleExecutable=binary.name, CFBundleVersion=version,
        CFBundleShortVersionString=version, NSHighResolutionCapable=True,
    )))
    run("swiftc", "-O", source / "scripts/desktop/Installer.swift", "-o", binary)
    identity = os.getenv("MAC_IDENTITY")
    sign = ["codesign", "--force", "--sign", identity or "-"]
    if identity:
        sign.extend(["--timestamp", "--options", "runtime"])
    else:
        # An Intel linker may leave the nested helper completely unsigned.
        run(*sign, contents / "Helpers/dl")
    run(*sign, app)
    run("codesign", "--verify", "--deep", "--strict", app)
    run(binary, "--self-test")
    (volume / "Applications").symlink_to("/Applications")
    image = Path(str(dest) + ".dmg")
    run("hdiutil", "create", "-volname", "Link Downloader", "-srcfolder",
        volume, "-fs", "HFS+", "-format", "UDZO", image)
    if identity:
        run(*sign, image)
        run("xcrun", "notarytool", "submit", image, "--keychain-profile", "bridge", "--wait")
        run("xcrun", "stapler", "staple", image)
        run("xcrun", "stapler", "validate", image)
        run("spctl", "--assess", "--type", "open", "--context", "context:primary-signature", image)
    run("hdiutil", "verify", image)


def windows(root, source, exe, dest, version):
    compiler = shutil.which("iscc") or Path(os.environ["ProgramFiles(x86)"]) / "Inno Setup 6/ISCC.exe"
    for file in (exe, source / "scripts/launchers/Install.cmd", source / "LICENSE"):
        shutil.copy(file, root)
    options = []
    if os.getenv("WIN_THUMBPRINT"):
        options = ["/DSign", '/Sbridge=$q' + os.environ["SIGNTOOL"] +
                   '$q sign /sha1 ' + os.environ["WIN_THUMBPRINT"] +
                   ' /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $f']
    run(compiler, "/Qp", f"/DVersion={version}", f"/DFiles={root}", f"/DPackage={dest.name}",
        f"/DDestination={dest.parent}", *options, source / "scripts/desktop/setup.iss")
    installer = Path(str(dest) + ".exe")
    if options:
        run(os.environ["SIGNTOOL"], "verify", "/pa", installer)
    installed = root / "Installed"
    silent = ["/SP-", "/VERYSILENT", "/NORESTART", "/SUPPRESSMSGBOXES"]
    run(installer, *silent, f"/DIR={installed}", timeout=120)
    if (installed / "dl.exe").read_bytes() != exe.read_bytes():
        raise RuntimeError("Inno Setup installed a different executable")
    run(installed / "dl.exe", "gopeed", "install", "--help")
    run(installed / "unins000.exe", *silent, timeout=120)
    if (installed / "dl.exe").exists():
        raise RuntimeError("Windows uninstall failed")


def linux(root, source, exe, dest, version):
    payload = root / "payload"
    for directory in ["bin", "share/applications", "share/doc/link-downloader-rust"]:
        (payload / "usr" / directory).mkdir(parents=True)
    shutil.copy(exe, payload / "usr/bin/dl-bridge")
    launcher = payload / "usr/bin/link-downloader-setup"
    script = (source / "scripts/launchers/install.sh").read_text(encoding="utf-8")
    launcher.write_text(script.replace('"$dir/dl"', '/usr/bin/dl-bridge'), encoding="utf-8")
    launcher.chmod(0o755)
    shutil.copyfile(source / "LICENSE", payload / "usr/share/doc/link-downloader-rust/copyright")
    entry = payload / "usr/share/applications/link-downloader-rust.desktop"
    entry.write_text("""[Desktop Entry]
Type=Application
Name=Link Downloader
Comment=Set up Gopeed and missing video tools
Comment[zh_CN]=安装 Gopeed 扩展和缺少的媒体工具
Exec=/usr/bin/link-downloader-setup
Terminal=true
Icon=folder-download
Categories=Network;FileTransfer;
Actions=Update;Uninstall;

[Desktop Action Update]
Name=Get update
Exec=/usr/bin/dl-bridge gopeed update

[Desktop Action Uninstall]
Name=Remove stopped companion
Exec=/usr/bin/dl-bridge gopeed uninstall
""", encoding="utf-8")
    run("desktop-file-validate", entry)
    spec = root / "bridge.spec"
    spec.write_text(f"""Name: link-downloader-rust
Version: {version}
Release: 1
Summary: Gopeed video and cloud companion
License: GPL-3.0-only
Requires: xdg-utils
%global debug_package %{{nil}}
%global __os_install_post %{{nil}}
%description
Install the local dl bridge for Gopeed Desktop.
%install
mkdir -p %{{buildroot}}
cp -a "{payload}/usr" %{{buildroot}}/
%files
/usr/bin/dl-bridge
/usr/bin/link-downloader-setup
/usr/share/applications/link-downloader-rust.desktop
/usr/share/doc/link-downloader-rust
""")
    run("rpmbuild", "--define", f"_topdir {root}", "-bb", spec)
    rpm, = (root / "RPMS").glob("*/*.rpm")
    run("rpm", "-K", rpm)
    run("rpm", "-qpl", rpm)
    shutil.copyfile(rpm, str(dest) + ".rpm")
    arch = subprocess.check_output(["dpkg", "--print-architecture"], text=True).strip()
    (payload / "DEBIAN").mkdir()
    (payload / "DEBIAN/control").write_text(f"""Package: link-downloader-rust
Version: {version}
Architecture: {arch}
Maintainer: JeffeyChou <JeffeyChou@users.noreply.github.com>
Depends: libc6 (>= 2.39), libgcc-s1, xdg-utils, ca-certificates
Description: Gopeed video and cloud companion
""")
    deb = str(dest) + ".deb"
    run("dpkg-deb", "--root-owner-group", "--build", payload, deb)
    run("dpkg-deb", "--extract", deb, root / "check")
    installed = root / "check/usr/bin/dl-bridge"
    if installed.read_bytes() != exe.read_bytes():
        raise RuntimeError("Debian package changed the executable")
    run(installed, "gopeed", "install", "--help")


def main():
    source = Path(sys.argv[1]).resolve()
    if not (source / "scripts/desktop").is_dir():
        return
    version = json.loads((source / "gopeed/dl-bridge/manifest.json").read_bytes())["version"]
    target = sys.argv[2]
    dest = Path("dist").resolve() / f"dl-bridge-{version}-{target}"
    dest.parent.mkdir(exist_ok=True)
    if any(
        Path(str(dest) + "." + suffix).exists() for suffix in ("exe", "dmg", "deb", "rpm")
    ):
        raise FileExistsError(dest)
    exe = source / "target/release" / ("dl.exe" if os.name == "nt" else "dl")
    with tempfile.TemporaryDirectory() as temp:
        build = {"darwin": mac, "win32": windows, "linux": linux}[sys.platform]
        build(Path(temp), source, exe, dest, version)


if __name__ == "__main__":
    main()
