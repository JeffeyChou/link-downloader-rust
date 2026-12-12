"""Build the public Gopeed ZIP from the unpaired source, never from DL_HOME."""
import hashlib
import json
import re
import zipfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "gopeed" / "dl-bridge"
FILES = ("manifest.json", "index.js", "discover.js")


def main():
    data = {name: (SOURCE / name).read_bytes() for name in FILES}
    data["LICENSE"] = (ROOT / "LICENSE").read_bytes()
    manifest = json.loads(data["manifest.json"])
    version = manifest["version"]
    if manifest["name"] != "dl-bridge" or not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Invalid extension name or version")
    if {script["entry"] for script in manifest["scripts"]} != set(FILES[1:]):
        raise ValueError("Review the extension script list before packaging")
    for key, expected in (
        ("token", ""),
        ("quark_account", ""),
        ("endpoint", "http://127.0.0.1:9631"),
        ("allow_cloud_save", False),
    ):
        values = [s["value"] for s in manifest["settings"] if s["name"] == key]
        if values != [expected]:
            raise ValueError(f"Refusing to package non-default {key}")

    output = ROOT / "dist" / f"dl-bridge-{version}.zip"
    output.parent.mkdir(exist_ok=True)
    with zipfile.ZipFile(output, "x") as archive:
        for name, content in data.items():
            # Fixed timestamps and permissions keep identical builds reproducible.
            info = zipfile.ZipInfo(name)
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            archive.writestr(info, content)
    digest = hashlib.sha256(output.read_bytes()).hexdigest()
    checksum = f"{digest}  {output.name}\n"
    with output.with_suffix(".zip.sha256").open("x", encoding="ascii", newline="\n") as f:
        f.write(checksum)
    print(checksum, end="")


if __name__ == "__main__":
    main()
