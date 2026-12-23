"""Install the Freefall planner beside this script or an existing RustySky build."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import venv


SOURCE = Path(__file__).resolve().parent
ARCHIVE_SHA256 = "a8e54cba5d96e174ca1febd4f8f8865d6214104a069994081ef3df1d44febf6f"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--install-to", type=Path, metavar="DIR",
                        help="directory containing the RustySky binaries")
    args = parser.parse_args()
    if sys.version_info < (3, 11):
        parser.error("Freefall requires Python 3.11 or newer.")
    if hashlib.sha256((SOURCE / "upstream.zip").read_bytes()).hexdigest() != ARCHIVE_SHA256:
        parser.error("Freefall source archive does not match the pinned version.")

    dest = SOURCE
    if args.install_to:
        dest = args.install_to.resolve() / "engine" / "freefall"
        if dest != SOURCE:
            dest.mkdir(parents=True, exist_ok=True)
            for name in ("setup.py", "README.md", "bridge.py", "requirements.txt", "upstream.zip"):
                shutil.copy2(SOURCE / name, dest / name)

    env = dest / ".venv"
    python = env / ("Scripts/python.exe" if sys.platform == "win32" else "bin/python")
    if not python.exists():
        venv.EnvBuilder(with_pip=True).create(env)
    subprocess.run([
        python, "-I", "-m", "pip", "--disable-pip-version-check", "install",
        "--only-binary=:all:", "--no-deps", "--require-hashes",
        "-r", dest / "requirements.txt",
    ], check=True)
    subprocess.run([
        python, "-I", "-c",
        "import sys; sys.path.insert(0, sys.argv[1]); "
        "from freefall.brain.loop import Brain; from freefall.capture import FrameRing; "
        "from PIL import features; assert features.check_codec('jpg')",
        dest / "upstream.zip",
    ], check=True)
    probe = subprocess.check_output(
        [python, "-I", "-u", dest / "bridge.py", "--probe"], timeout=15
    )
    if json.loads(probe) != {"type": "ready", "engine": "freefall"}:
        raise SystemExit("Freefall bridge failed its startup check.")
    print("Freefall is ready in", dest)


if __name__ == "__main__":
    main()
