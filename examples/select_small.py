"""Example external tool: inspect metadata, choose a small variant, execute a plan."""
import argparse
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sdk"))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sdk" / "python"))
from downloader import Client, DownloadError  # noqa: E402


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("url")
    parser.add_argument("--workspace", default=".")
    parser.add_argument("--output", default="artifacts")
    args = parser.parse_args()
    client = Client.from_workspace(args.workspace)
    probe = client.probe(args.url)
    variants = [v for v in probe["variants"] if v["native_http"] and v["size"] is not None]
    options = {"output": args.output}
    if variants:
        options["variant"] = min(variants, key=lambda v: v["size"])["id"]
    plan = client.plan(probe["id"], **options)
    print(json.dumps(client.execute(plan["id"]), indent=2))


if __name__ == "__main__":
    try:
        main()
    except DownloadError as error:
        print(json.dumps(error.result), file=sys.stderr)
        raise SystemExit(1) from error
