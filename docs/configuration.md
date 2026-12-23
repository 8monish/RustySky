# Configuration Guide (`rustysky.toml` v1)

RustySky stores configuration in `~/.config/rustysky/rustysky.toml` (or pass `--config <FILE>` on any command). Secrets never belong in `rustysky.toml`.

See the full annotated template in [`rustysky.example.toml`](../rustysky.example.toml).

## Why five roles (and why you only need one model)

RustySky separates desktop automation into five independent roles under `[routing]`:

| Role | What it does | Built-in default (no model needed) |
| --- | --- | --- |
| `speech` | Turns voice into text or forwards realtime audio | `"disabled"` (or `"passthrough"` for realtime voice+screen models) |
| `brain` | Reads the goal and screenshot, plans the next step | **Required for standalone `rustysky run`** |
| `decide` | Fast yes/no/choice guardrails (addressability, risk checks) | `"local"` (built-in deterministic rules) |
| `motor` | Translates a target into pointer coordinates | `"direct"` (direct coordinates, zero CUDA) |
| `verify` | Checks whether an action changed the expected screen/window state | `"os"` (instant OS predicate checks, zero CUDA) |

You can reuse one provider across multiple roles and override `model` per role, just like the default template in `rustysky.example.toml`:

```toml
version = 1

[providers.shared]
kind = "deepseek-chat"
endpoint = "https://api.deepseek.com"
api_key_env = "DEEPSEEK_API_KEY"
credential_name = "work"
thinking = false

[routing]
speech = "disabled"
brain = { provider = "shared", model = "deepseek-chat" }
decide = "local"
motor = "direct"
verify = { provider = "shared", model = "deepseek-reasoner" }

[control]
model_timeout_secs = 60
action_block_enabled = false

[ui]
locale = "en"
hud_scale = 1.0
```

## Explicit model IDs (no hidden stale defaults)

Starting in `v0.4.0`, generic and local provider kinds do **not** silently inject hardcoded legacy model IDs. Set `model = "<your-model-id>"` explicitly (either on `[providers.<name>]` or per role inside `[routing]`) for:

- `openai`, `openai-compat`, `openai-compatible`, `openai-responses`
- `anthropic`
- `gemini-http`
- `ollama`
- `openai-transcribe`
- `cerebras`
- `sglang-omni`, `openai-grounding`

If `model` is omitted on these kinds, RustySky returns a configuration error. Official single-protocol endpoints keep aligned defaults: `deepseek-chat` -> `deepseek-chat`, `gemini-live` -> `gemini-4-live`, and `qwen-omni-realtime` -> `qwen3.8-omni-flash-realtime`.

## Storing API keys privately

Use either standard environment variables (`DEEPSEEK_API_KEY`, `GEMINI_API_KEY`, `DASHSCOPE_API_KEY`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`) or RustySky's owner-only credentials store (`~/.config/rustysky/env`, `chmod 600`):

```sh
# Preferred: reads one secret from stdin (never appears in process argv)
printf '%s\n' "$DEEPSEEK_API_KEY" | rustysky credential set work

# Inspect stored key names (values are never printed)
rustysky credential list
```

Local loopback endpoints (`127.0.0.1`, `localhost`) skip API keys unless you explicitly set `api_key_env` or `credential_name`.

## Execution modes, pacing, and HUD settings

Under `[control]`:
- `execution_mode`:
  - `"automatic"` allows direct action on locally typed requests, including actions that Standard would send for review. External clients cannot enable it over public IPC. The local Stop control, protected input checks, repeat guards and takeover remain active.
  - `"standard"` (default) runs routine actions directly and pauses risky actions at the local `Confirm` card.
  - `"step_confirm"` requires local confirmation before each desktop action and each still export.
  - `"dry_run"` plans and reports actions without touching the desktop (`executed = false`).
  - `"guide"` provides guidance without desktop input.
- `engine`: how an HTTP Brain controls the desktop. Realtime Brains always use tool calls.
  - `"freefall"` runs the [upstream Freefall planner](https://github.com/walidboulanouar/freefall/tree/5eacc6ac6225f3ae2a6d122ddeb70dbf8dff1f9d) for screen jobs. [Install its local runtime](../engine/freefall/README.md) first. Select **Adaptive** under **Settings → Desktop engine** or set `engine = "freefall"` under `[control]` and restart. Each job starts a Python process with the task, recent context and screen image. RustySky keeps provider credentials, model requests, screen capture, approvals, input and the HUD on the Rust side. Freefall can request additional confirmation. A missing runtime stops the job. Local shortcuts, text-only requests without a display and realtime voice keep their existing paths.
  - `"script"` (default) uses a native Rust adaptation of [Freefall](https://github.com/walidboulanouar/freefall). It streams complete command lines through the normal desktop controls. Questions can end with an answer or drawing. Actions can continue from fresh screenshots for up to 40 turns. The engine checks for repeated typing and unchanged screens before accepting completion. These checks cannot prove an action succeeded. Use Guide mode to prevent desktop input.
    - `model_timeout_secs` (or the provider's `timeout_secs`) limits each model request. After a transient failure the retries share up to 15 seconds. If a Gemini stream times out or becomes unavailable before any command arrives, the engine can retry the same request with a single response from the same model.
    - Opening the editor during a task cancels pending work. The replacement prompt receives the interrupted request as context for one turn. Cancelling the edit discards that context.
  - `"tools"`: the model uses function calling, and one time limit covers the whole job. Choose it for tools the script engine leaves out, such as `save_screenshot` and `action_block`.
- `pacing`:
  - `"quick"`: minimal pause before clicking.
  - `"standard"` (default): balanced human-readable motion.
  - `"calm"`: adds a `300 ms` pre-click guard; any user pointer movement past the guard threshold (`3 px` observed on 2x macOS M4) cancels the click cleanly.
- `unknown_text_focus`: `"block"` (default) or `"confirm"`. On macOS, `"confirm"` allows a named single-operation approval prompt only when both accessibility queries return `kAXErrorNoValue` (`-25212`) for the same stable foreground application and window. Secure input, secure fields, and query errors always block.
- `interrupt_on_external_input`: `false` by default. When enabled, external injected input may pause or trigger double-Escape, never approve confirmations, send F8 pointing, or restore monitor health.
- `wayland_monitor`: `false` by default. Enables opt-in read-only evdev monitoring for physical interruption tracking on Linux Wayland.
- `wayland_restore_token`: `false` by default. Permits storing only the ScreenCast selection token privately so repeated Wayland captures can reuse the chosen screen. Grants no input or approval rights.

### Freefall fallbacks

Freefall screen jobs use the brain route first. To add one or more backups, choose a vision model in Settings, select **Save as fallback**, and restart RustySky. A blank key field reuses the selected provider's credential. A new key creates a separate reference in the current user's private credentials file. **Move up** changes the order. **Remove** removes the route from the fallback list and keeps the provider and key available for reuse.

The following example assumes `gemini` and `openrouter` are configured vision providers. A provider name uses its saved model. An inline table selects a specific model while keeping that provider's credentials.

```toml
[control]
engine = "freefall"
freefall_fallbacks = [
  { provider = "gemini", model = "gemini-3.1-flash-lite" },
  "openrouter",
]
```

Each attempted provider can receive the task, recent conversation and screen images. Its own charges may apply. A saved key alone never adds a provider to the list. Credentials stay with their respective endpoints. The OpenRouter output limit for Freefall is 1,024 tokens per request.

Before any reply text arrives, HTTP 429, insufficient credits (402), an explicit Gemini free-tier billing denial, context or token limits and temporary service failures can switch routes automatically. Other permission failures stop the request. After a partial reply, Freefall plans the next step using the current state. An already delivered stream is never replayed on another provider.

### Sessions and Persistent mode

The sun and moon controls change both windows and the Sky bar. The app stores this preference in the appearance file alongside the main configuration. The glass effect samples a local wallpaper. On Windows, the minimize control in Sessions folds an idle window into the text field.

The Sessions window uses a private connection to the local app. **Auto model** uses the configured route order. Other choices pin a single route to the selected conversation. Chat archives live in `sessions/<profile>.json` under the configuration directory. Temporary chats remain in memory. A compact reference of up to 12,000 characters retains recent messages and excerpts from older exchanges. The complete saved messages are available in the sidebar, including older pages.

**Persistent** works with Freefall. Its time limit ranges from one minute to 8,760 hours. Between passes, a read-only check compares progress with the original request. Provider waits count against the same limit. Select Resume or enter “continue” after a pause to check the current state and continue the same task. The original deadline still applies and any power action is cleared. Closing the window or pressing Stop ends the run. The optional sleep or shutdown choice resets after submission. Only a successful verification starts the cancelable 30-second countdown. Timeout and cancellation never request a power change.

RustySky observes numeric Retry-After and Gemini retry delays. During cooldown the next question skips the affected route. When every route is cooling down, a delay of up to eight seconds is retried once automatically within the job deadline. Longer waits pause the job and show the remaining time. The primary becomes eligible again automatically after its cooldown.

### HUD, memory and screenshots

Under `[ui]`:
- `locale`: `"en"`, `"zh-cn"`, `"ja"`, `"ko"`, `"es"`, `"pt-br"`, `"ru"`, `"de"`
- `hud_style`: `"sky"` (default), `"pill"`, `"companion"`, `"tray-only"`. The Sky bar also shows the current exchange as a small chat: your request, the replies and, when a job stops early, the reason. It leaves a few seconds after the job ends and never appears in screen captures the model receives
- `hotkey`: `"Ctrl+Space"` by default, or any combination of `Ctrl`, `Alt`, `Shift` and `Win` with a letter, digit, `Space` or `F1` to `F24`. `"off"` disables it. Windows only for now, and only while the resident application runs.
- `hud_anchor`: `"top-left"`, `"top-right"`, `"middle-left"`, `"middle-right"`, `"bottom-left"`, `"bottom-right"`
- `hud_scale`: `0.5` to `3.0`
- `share_annotations`: `false` by default. On Windows, allows only the separate non-interactive passive annotation layer to be shared when display affinity exclusion is effective. Pill, Panel, Canvas, Confirm, review previews, and REC remain excluded.

Under `[memory]`:
- `enabled`: `false` by default. `instructions`: standing instructions of up to 1500 characters that the model follows in every session, even while memory is off.

**Settings → Memory → Manage** opens the active profile's notes. Edit one fact per line, up to 1,500 characters total. Saving checks for concurrent edits and refreshes the running session when memory is enabled. If another window changed the notes, copy any edits you want to keep, then cancel and reopen the editor. Turning memory off preserves the saved notes.

With memory on, enter `remember My test browser is Firefox` in the local bar. Saved facts are reference material. They cannot authorize an action. The model receives them while memory is enabled, including when a configured fallback takes over. API keys belong in the provider settings. RustySky rejects common credential formats in notes.

The [desktop skills](../skills/desktop) are built into the Script and Freefall engines. English keywords in the current screen request select brief guidance for reading, locating, following up, typing, troubleshooting or verifying. Selection takes place locally and adds no separate model request.

Under `[screenshots]`:
- Still Export is off by default. Set `dir` to a local directory to let the Brain request `save_screenshot` in `"standard"` or `"step_confirm"`. Each save shows a local notice. In `"step_confirm"`, you must approve each save. At most one original pre-action or reviewed frame can be saved per turn. File paths and image bytes stay out of model feedback and memory.

These preferences can be changed persistently in `rustysky ui` (`4 System`) or by editing `rustysky.toml`, and temporarily overridden per command via `--locale`, `--hud-style`, `--hud-anchor`, `--hud-scale`, and `--skin`. Changing `[control]` opt-ins or `[screenshots]` directories applies to new sessions or after restarting the daemon.

## Optional local recording, watch, EOT, and provider metadata

- `[recording]` (human-initiated only via CLI/TUI/popover; never exposed to AI models or MCP):
  - `output_dir`: target directory for finalized MP4 files (defaults to `~/.config/rustysky/recordings`).
  - `include_hud`: `true` by default; `false` omits RustySky's HUD when supported by the OS recorder (on Windows without capture exclusion support, returns a clean unsupported error).
  - `max_disk_mb`: optional positive cap; old recordings are never auto-deleted (stops cleanly when full).
- `[watch]` (optional passive local-first monitor; holds zero desktop control authority):
  - `enabled`: `false` by default; `interval_ms` (default `2000`), `allow_remote` (`false`), optional `max_calls`, optional `condition`.
- `[control.speech_eot]` (optional external HTTP end-of-turn sidecar):
  - `enabled`: `false` by default; optional `endpoint`, `timeout_ms`, and `threshold` (`0.0` to `1.0`).
- Per-provider `[providers.<name>]` fields:
  - `timeout_secs`: optional positive integer (`>= 1`). HTTP models are asked again up to twice after a rate limit, an overload (HTTP 500, 502 to 504, 529) or a broken connection, unless part of the reply has already arrived.
  - `vision_max_edge`: optional positive pixel limit (`>= 1`); HTTP Brain defaults to `1280` without upscaling.
  - `vision_detail`: optional image detail (`auto`, `low`, `high`, or `original`); Gemini Live maps `low`/`high` to `mediaResolution`, which trades image tokens for detail.
  - `http_headers`: optional map of non-secret public HTTP headers sent on HTTP model and transcription requests only (never sent on proxy handshakes or WebSocket upgrades).
  - `transcription_language`: optional BCP 47 tag sent only on Speech transcription requests (including non-streaming retries), independent of `[ui] locale`.
- Ollama Cloud credentials: only HTTPS requests targeting `ollama.com` resolve the default Ollama Cloud API key; HTTP, localhost, custom endpoints, and lookalike hostnames never receive a default cloud key unless `api_key_env` or `credential_name` is set explicitly.

## Network proxies

Model HTTP requests and WebSocket upgrades honor `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` (and lowercase variants) plus `NO_PROXY`, supporting `http://` CONNECT tunnels and `socks5://` / `socks5h://` proxies. Unsupported proxy schemes fail cleanly without leaking credentials. Provider-configured `http_headers` are never attached to proxy handshakes or WebSocket upgrade requests. Connectivity probes used by `doctor` and `provider test` stay direct without auth headers.

## Upgrading from v0.3

Existing `v0.3` configs (`[profiles.*]` + string `[routing]`) continue to load automatically in `v0.4.2`. To convert your file to `version = 1` cleanly:

```sh
# Preview the exact unified diff without modifying anything
rustysky config migrate

# Apply the migration after saving a private backup
rustysky config migrate --apply
```

Run `rustysky config show --json` afterwards to verify the resolved providers and role bindings.
