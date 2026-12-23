# Freefall planner

RustySky runs Freefall's Python planner locally. The planner reads
`upstream.zip` directly. Its frame ring and image crops use Pillow. RustySky
handles the desktop, so setup skips Freefall's standalone application, MCP
server and audio drivers.

## Set up a checkout

Use Python 3.11 or newer with `venv` and `pip`. From the repository root on
Windows, run

```powershell
py -3.13 -I engine/freefall/setup.py
```

On macOS or Linux run `python3 -I engine/freefall/setup.py`. The installer
checks the Freefall source archive and installs a hash-pinned Pillow wheel in
`engine/freefall/.venv`. It does not read API keys or change the system
Python environment. Internet access to the package index is needed on first
install unless a matching wheel is already available locally.

## Select the planner

For an HTTP vision model, choose **Settings → Desktop engine → Freefall**.
Alternatively, set `engine = "freefall"` in the `[control]` section
of `~/.config/rustysky/rustysky.toml`. Add the section if it does not exist.
Restart RustySky after changing the setting. A screen-based request shows
“Freefall is reading the screen…” on the Sky bar. Text-only requests with
no screen and realtime sessions keep their existing routing.

## Install beside the application

On macOS and Linux, extract the portable release archive into a directory you
can write to. Run `python3 -I engine/freefall/setup.py` from that directory
and launch `./rustysky-app`. The macOS disk image and the Linux system
packages do not include this optional Python runtime setup.

For the Windows ZIP, extract the entire archive into a user-writable folder.
For the Windows installer, locate the installation folder using the RustySky shortcut.
Open PowerShell in the folder containing `rustysky-app.exe` and run the two
commands below. The first sets up the local planner and checks it before the
application starts. Use the installed Python version in place of `-3.13` if
needed.

```powershell
py -3.13 -I engine/freefall/setup.py
if ($LASTEXITCODE -eq 0) { .\rustysky-app.exe }
```

After upgrading the ZIP, run setup again to check the updated engine. Keep
the `engine` directory beside the three executables. If you use
`scripts/install.ps1`, it copies these files and prints the setup command
for your installation directory.

For a local build in a separate directory, run
`py -3.13 -I engine/freefall/setup.py --install-to target/release`.
The destination is the directory containing the RustySky executables. Run
the same command after updating to refresh the bridge and dependencies. Setup
checks JPEG support and starts the bridge in probe mode. To repeat the startup
check without installing anything, run this from the destination directory.

```powershell
engine/freefall/.venv/Scripts/python.exe -I -u engine/freefall/bridge.py --probe
```

For a source-based distribution, ship `bridge.py`, `setup.py`, `requirements.txt`,
`upstream.zip` and this README in `engine/freefall` beside the executables.
Run setup on the destination machine in a user-writable directory. Python
virtual environments refer to the local interpreter, so exclude them from
archives.

## Check the planner without a provider key

After setting up a source checkout, run these from its root. The Python tests
exercise the upstream planner. The Rust test runs the controller against a
local model fixture and a simulated desktop. No real click or typing is sent.

```powershell
engine/freefall/.venv/Scripts/python.exe -I engine/freefall/test_bridge.py
cargo test --locked --test script_engine_suite freefall_plans -- --ignored
```

## Update the source archive

The archive contains the Python source and MIT license from
[Freefall 0.3.0](https://github.com/walidboulanouar/freefall/tree/5eacc6ac6225f3ae2a6d122ddeb70dbf8dff1f9d).
To reproduce it from a checkout containing that commit, run
`py -3.13 -I scripts/vendor-freefall.py path/to/freefall` from the RustySky
repository root. The script reads Git objects and takes the Pillow hashes
from the same revision's Windows lock file. To upgrade, review upstream
changes, update the revision in the script, check the license, regenerate
the archive, update its SHA-256 in `setup.py` and revise NOTICE.
