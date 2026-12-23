"""Refresh RustySky's Freefall source archive from a local Git checkout."""

import argparse
import hashlib
import io
from pathlib import Path
import subprocess
import tarfile
import zipfile


REVISION = "5eacc6ac6225f3ae2a6d122ddeb70dbf8dff1f9d"
ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "engine" / "freefall"


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("checkout", type=Path)
    checkout = args.parse_args().checkout.resolve(strict=True)
    # Read Git objects, never a developer's uncommitted files or credentials.
    source = subprocess.check_output([
        "git", "-C", str(checkout), "-c", "core.autocrlf=false", "archive", "--format=tar", REVISION,
        "LICENSE", "src/freefall", "scripts/brain-lock-windows.txt",
    ])
    with tarfile.open(fileobj=io.BytesIO(source)) as repo:
        license_text = repo.extractfile("LICENSE").read()
        license_file = ROOT / "THIRD_PARTY_LICENSES" / "freefall-MIT.txt"
        if license_file.read_text(encoding="utf-8").strip() != license_text.decode().strip():
            raise SystemExit("Review the upstream license before updating the snapshot.")
        lines = iter(repo.extractfile("scripts/brain-lock-windows.txt").read().decode().splitlines())
        pillow = [next(line for line in lines if line.lower().startswith("pillow=="))]
        while pillow[-1].endswith("\\"):
            pillow.append(next(lines))
        files = {"LICENSE": license_text}
        for entry in repo:
            if entry.isfile() and entry.name.startswith("src/freefall/"):
                files[entry.name.removeprefix("src/")] = repo.extractfile(entry).read()
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as output:
        output.comment = ("Freefall " + REVISION).encode()
        for path in sorted(files):
            info = zipfile.ZipInfo(path)
            info.create_system = 3
            output.writestr(info, files[path], zipfile.ZIP_DEFLATED, compresslevel=9)
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "upstream.zip").write_bytes(archive.getvalue())
    (OUT / "requirements.txt").write_text(
        "# From Freefall scripts/brain-lock-windows.txt at " + REVISION + "\n" + "\n".join(pillow) + "\n",
        encoding="utf-8", newline="\n",
    )
    print("upstream.zip SHA256", hashlib.sha256(archive.getvalue()).hexdigest())


if __name__ == "__main__":
    main()
