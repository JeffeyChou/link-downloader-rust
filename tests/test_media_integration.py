"""Opt-in real-executable tests using only locally generated media and loopback HTTP."""
import functools
import http.server
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[1]
BINARY = os.environ.get("DL_TEST_BINARY") or str(ROOT / "target" / "debug" / ("dl.exe" if os.name == "nt" else "dl"))
YTDLP = os.environ.get("DL_YTDLP") or str(ROOT / ".venv/bin/yt-dlp")

class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

@unittest.skipUnless(os.environ.get("DL_TEST_MEDIA") == "1", "set DL_TEST_MEDIA=1 with yt-dlp/ffmpeg/ffprobe installed")
class MediaTests(unittest.TestCase):
    def exercise(self, segmented_mp4):
        self.assertTrue(Path(YTDLP).exists() or shutil.which(YTDLP))
        with tempfile.TemporaryDirectory(prefix="dl-hls-") as temporary:
            root = Path(temporary)
            media = root / "origin"
            media.mkdir()
            kind = "fmp4" if segmented_mp4 else "mpegts"
            suffix = "m4s" if segmented_mp4 else "ts"
            command = ["ffmpeg", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=blue:s=128x72:r=10", "-f", "lavfi", "-i", "sine=frequency=440", "-t", "3", "-c:v", "libx264", "-g", "10", "-sc_threshold", "0", "-c:a", "aac", "-f", "hls", "-hls_time", "1", "-hls_list_size", "0", "-hls_segment_type", kind, "-hls_segment_filename", str(media / ("seg%03d." + suffix)), str(media / "video.m3u8")]
            subprocess.run(command, check=True, capture_output=True)
            server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(QuietHandler, directory=str(media)))
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                env = {**os.environ, "DL_YTDLP": YTDLP}
                result = subprocess.run([BINARY, "--json", "get", f"http://127.0.0.1:{server.server_port}/video.m3u8", "--allow-unknown", "--max-bytes", str(1 << 20), "--data", str(root / "state"), "-o", str(root / "output")], capture_output=True, text=True, timeout=60, env=env)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                task = json.loads(result.stdout)["data"]
                self.assertEqual(task["status"], "completed")
                if os.name == "posix":
                    self.assertEqual(Path(task["path"]).stat().st_mode & 0o777, 0o600)
                self.assertFalse(list((root / "output").glob("*.stage")))
                self.assertGreaterEqual(len(task["children"]), 3)
                output = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=codec_type:format=duration", "-of", "json", task["path"]], check=True, capture_output=True, text=True)
                metadata = json.loads(output.stdout)
                self.assertGreaterEqual(float(metadata["format"]["duration"]), 2.9)
                self.assertEqual({s["codec_type"] for s in metadata["streams"]}, {"audio", "video"})
                resumed = subprocess.run([BINARY, "--json", "resume", task["id"], "--data", str(root / "state")], capture_output=True, text=True, timeout=10, env=env)
                self.assertEqual(resumed.returncode, 0, resumed.stdout)
            finally:
                server.shutdown()
                server.server_close()
                thread.join()

    def test_transport_stream_hls(self):
        self.exercise(False)

    def test_fragmented_mp4_hls(self):
        self.exercise(True)

if __name__ == "__main__":
    unittest.main()
