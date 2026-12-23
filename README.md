# RustySky

An open alternative to OpenAI's Skydive, written in Rust. Press a shortcut, say or type what you want, and an AI you choose looks at your screen and works the mouse and keyboard for you.

![The bar on light and dark desktops: ready, typing, listening, paused and working](docs/images/states.png)

- **Your model.** Run one on your own computer with Ollama, LM Studio, llama.cpp or vLLM, or use a key for OpenAI, Anthropic, Google Gemini, DeepSeek, Cerebras, OpenRouter, Groq, Mistral or xAI. Any other server that speaks the OpenAI format works too.
- **Your other AI apps.** Claude Code, Codex, Cursor, OpenCode, Antigravity and any MCP client can use the same screen, mouse and keyboard.
- **Desktop permissions.** Standard asks before risky actions. Automatic runs local typed tasks directly. Move the mouse to take over or press Esc twice to stop.
- **Desktop engines.** Run the native Script or Tools engine, or use the upstream Freefall planner in an isolated local Python environment.

RustySky is not affiliated with OpenAI. It is built on [DeskDive](https://github.com/lymvista/DeskDive), which provides the desktop control engine.

## Get started

| | Installer | Without installing |
| --- | --- | --- |
| **Windows** 10 and 11 | [Setup](https://github.com/8monish/RustySky/releases/latest/download/RustySky-windows-x64-setup.exe) | [zip](https://github.com/8monish/RustySky/releases/latest/download/rustysky-x86_64-pc-windows-msvc.zip) |
| **macOS** 11 or newer | [Apple silicon](https://github.com/8monish/RustySky/releases/latest/download/RustySky-macos-apple-silicon.dmg), [Intel](https://github.com/8monish/RustySky/releases/latest/download/RustySky-macos-intel.dmg) | [Apple silicon](https://github.com/8monish/RustySky/releases/latest/download/rustysky-aarch64-apple-darwin.tar.gz), [Intel](https://github.com/8monish/RustySky/releases/latest/download/rustysky-x86_64-apple-darwin.tar.gz) |
| **Debian and Ubuntu** | [x86-64](https://github.com/8monish/RustySky/releases/latest/download/RustySky-linux-x86_64.deb), [ARM](https://github.com/8monish/RustySky/releases/latest/download/RustySky-linux-aarch64.deb) | [x86-64](https://github.com/8monish/RustySky/releases/latest/download/rustysky-x86_64-unknown-linux-gnu.tar.gz), [ARM](https://github.com/8monish/RustySky/releases/latest/download/rustysky-aarch64-unknown-linux-gnu.tar.gz) |
| **Fedora and openSUSE** | [x86-64](https://github.com/8monish/RustySky/releases/latest/download/RustySky-linux-x86_64.rpm), [ARM](https://github.com/8monish/RustySky/releases/latest/download/RustySky-linux-aarch64.rpm) | the same archives |

The downloads are not signed with a paid developer certificate, so your system asks before the first start:

- **Windows:** choose **More info**, then **Run anyway**.
- **macOS:** open RustySky once, then allow it under **System Settings > Privacy & Security > Open Anyway**. It then asks for **Screen Recording**, **Accessibility** and **Input Monitoring**, to see the screen, control it, and notice when you take over. After you allow them, quit RustySky from the menu bar and open it again.

`SHA256SUMS` on the [release page](https://github.com/8monish/RustySky/releases/latest) lists the checksum of every file.

The first start plays a short introduction and then opens settings. Pick a provider, press **Find** to list its models, choose one that can see images, and save.

![The introduction](docs/images/introduction.png)

### Build it yourself

You need [Rust](https://rustup.rs) 1.95 or newer.

```sh
git clone https://github.com/8monish/rustysky
cd rustysky
cargo build --release
```

On Windows without the Visual Studio C++ tools, use the GNU toolchain instead:

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release
```

Then open `target/release/rustysky-app`.

| Program | What it is |
| --- | --- |
| `rustysky-app` | Double-click this. It starts RustySky without a console window. |
| `rustysky` | The application and its command line. |
| `rustysky-settings` | The settings window. |

Keep the three files in the same folder.

### Use the Freefall engine

In a Windows source checkout, run `py -3.13 -I engine/freefall/setup.py --install-to target/release` after building. For a Windows ZIP containing the engine folder, run `py -3.13 -I engine/freefall/setup.py` in the extracted directory. See the [setup guide](engine/freefall/README.md) for requirements.

Choose **Settings → Desktop engine → Adaptive** and restart RustySky. Choose a vision model for screen questions and actions. Freefall plans the steps. RustySky sends requests to your configured model, checks each action and displays replies and confirmation cards. The Sky overlay uses springs and glass effects adapted from [rust-glass](https://github.com/MasterKPG/rust-glass).

For automatic failover, choose another vision model under **Model**, then select **Save as fallback**. Reuse the saved key by leaving the key field blank or enter a separate one. Set the order under **Automatic fallbacks** and restart once. On a rate limit, RustySky can send the same question, recent conversation and screen image to the next provider. Only add providers you trust with this data. See [fallback settings](docs/configuration.md#freefall-fallbacks).

On Linux and macOS, use the portable `.tar.gz` archive for Freefall. Extract it into a writable folder and run `python3 -I engine/freefall/setup.py` there. The system packages and macOS disk images run the native engines.

### Give RustySky context

Turn on **Settings → Memory** and restart if prompted. Type `remember My project uses Firefox for browser tests` in the bar to save a fact across sessions. Use the pencil beside **Memory** to review, edit or remove individual lines. When enabled, notes go to the selected model and any fallback used for the job. Keep private information out. Use **Custom instructions** for standing directions.

For screen jobs, Freefall and Script select a [built-in skill](skills/desktop) for the current request. Try “Where is the export button?” followed by “Click that button now.” RustySky checks the latest image for the target. Other skills cover reading the screen, entering text, diagnosing errors and verifying changes. Automatic adds a [skill for delegated work](skills/desktop/autonomous.md) that directs the model to carry out available steps, check the result and report concrete blockers without asking for permission.

### Sessions and long tasks

Click the sidebar icon beside the microphone to open **Sessions**. On Windows, the minimize button in the glass header returns to the floating text field with the same draft. Drag the title to move the window or double-click to maximize or restore it. Clicking elsewhere keeps the draft in memory. While a task is paused, select **Resume** or type “continue” to check the current screen and continue the interrupted work. Stop cancels that work. Resuming a persistent task keeps its deadline and clears any completion power action.

Select the sun or moon in the sidebar or at the top of Settings to switch between light and dark. The choice applies to both windows and the Sky bar. [Preview light mode](docs/images/sessions-light.png).

On Windows, **Ctrl+E** moves the current draft from the Sky bar into Sessions. **Shift+Enter** adds a new line. The editor wraps and scrolls. A paste over 32 KiB opens in Sessions without submitting. The send limit is 128 KiB.

![Sessions with model, permissions and persistent task controls](docs/images/sessions.png)

Each chat keeps its own draft while the window is open. Saved chats reopen with their history. For long chats, RustySky condenses earlier exchanges locally and sends recent messages with selected goals, constraints and results. Open **New temporary chat** to keep that conversation in memory until RustySky exits.

With Freefall, **Auto model** follows your fallback order. Selecting a specific model pins it to the chat. **Automatic** under desktop permissions skips step approvals for local typed tasks, including risky actions. Use it only for tasks you trust.

**Persistent** sets a time limit in hours and minutes. Sky minimizes Sessions while working, checks the result against the original request and continues unfinished work. If all models are rate limited, it can wait and retry within the time limit. Closing Sessions, taking over or pressing Stop interrupts the run. Repeated lack of progress, unresolved blockers and timeout also end it.

The completion action defaults to **Do nothing**. Sleep and shutdown apply to one task only, after a model reports evidence of completion and a visible 30-second countdown expires. The model can misjudge completion. Save open work before enabling either option.

## Use it

Try asking **“Where is Save?”** The model can point it out on your screen and answer above the Sky bar. Follow up with **“Click it now”** to ask it to act. Choose **Guide** mode if you want explanations and drawings while keeping all clicks and typing under your control.

![A user question and RustySky's reply above the Sky bar](docs/images/sky-chat.png)

Some commands work locally without waiting for a model. Try **“Open Notepad”** on Windows, **“Scroll down half a page”**, or **“New tab”** in a browser. Longer requests go to your model. The Sky bar shows when it is waiting, retrying, or checking an action.

| To | Do this |
| --- | --- |
| Open the bar | Press **Ctrl + Space**, or click the bar |
| Send a task | Type it and press Enter |
| Talk | Click the microphone |
| Add something while it works | Press **Ctrl + Space** and type. It pauses while you write. |
| Take over | Move the mouse or type anywhere else |
| Stop | Press **Esc** twice quickly, or click the stop button |
| Move the bar | Drag it |
| Open settings | Right-click the tray icon |

Many code editors use Ctrl + Space for suggestions. Change or turn off the shortcut under **Open RustySky** in settings.

Voice needs a model that listens by itself, such as Gemini Live, or a transcription service, which you choose under **Voice**.

![The settings window](docs/images/settings.png)

## Let other AI apps use your computer

Turn an app on under **Let other AI apps use this computer**, or run:

```sh
rustysky connect claude-code   # or codex, cursor, opencode, antigravity
```

For any other MCP client, add a local server with the command `rustysky` and the argument `mcp`. The same confirmations and stop controls apply.

## Privacy

- The selected model and configured fallbacks can receive your task, screen image and relevant chat context. Use only local routes to keep these on your computer.
- Sessions stores typed desktop conversations under `~/.config/rustysky/sessions/`. Memory notes are separate. Common credential patterns are filtered, but private text can still appear in history.
- API keys are kept in `~/.config/rustysky/env`, readable only by your account. They are never written to the settings file.
- The bar is hidden from screenshots and screen sharing where the system supports it.

An AI that controls a computer can make mistakes, and text on a page or in a file can try to mislead it. For sensitive tasks, keep **Desktop permissions** on *Risky actions* or stricter and watch it with anything you cannot undo. [SECURITY.md](SECURITY.md) explains the limits.

## Performance

Release build on a Windows 11 laptop with 16 threads and 8 GB of memory:

| | |
| --- | --- |
| Start to ready | about 0.23 s |
| Shortcut to a focused bar | about 6 ms (25 ms the first time) |
| Enter to the model receiving your task and screen | about 165 ms |
| Memory while idle / working | 49 MB / 103 MB |
| Processor while idle / working | under 0.5% / about 6% of one core |
| Program size | 12.5 MB, plus 8.9 MB for the settings window |

These come from a few runs against a stand-in model on the same computer, so they leave out the time a real model takes to think. That will be most of what you wait for.

## Platforms

RustySky is developed and used on Windows 11. For Linux and macOS, every release is built, tested, installed and started automatically on GitHub's machines, but it has not been used by hand there, so expect rough edges. The global shortcut is Windows only for now. Linux needs glibc 2.35 or newer, such as Ubuntu 22.04 or Debian 12.

## More

- [Every setting](docs/configuration.md)
- [Command line, terminal console and MCP](docs/cli-and-tui.md)
- [How it works](docs/architecture.md)

## License

MIT or Apache-2.0, at your option. RustySky is a modified version of DeskDive v0.4.2, used under the same licenses. See [NOTICE](NOTICE).
