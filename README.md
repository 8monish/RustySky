# RustySky

A desktop agent in Rust that sees your screen and works your apps, with any model you choose.

Type or say what you want. RustySky moves the pointer, types and opens apps while you watch. Move your mouse and it pauses. Press Esc twice and it stops. It asks before it sends, deletes or pays for anything.

**Status: early development.** The engine works. The on-screen bar and the settings window are being rebuilt.

## What you can plug in

- Local models through Ollama, LM Studio, llama.cpp, vLLM or any OpenAI-compatible server
- Your own API keys for OpenAI-compatible services, Anthropic, Gemini, DeepSeek and Qwen
- Coding agents, over MCP: `rustysky connect claude-code` (also `codex`, `opencode`, `cursor`)

It runs on Windows, macOS and Linux.

## Build

Needs Rust 1.89 or later.

```sh
cargo build --release
./target/release/rustysky ui      # set up a model
./target/release/rustysky run     # start
```

Settings are described in [docs/configuration.md](docs/configuration.md), and commands in [docs/cli-and-tui.md](docs/cli-and-tui.md).

## Privacy

Your commands and screenshots go to the model you select. With a local model they stay on your computer. API keys are kept in a file only you can read, outside the settings file.

## Credits and license

RustySky is built on [DeskDive](https://github.com/lymvista/DeskDive) 0.4.2, Copyright (c) 2026 DeskDive contributors. See [NOTICE](NOTICE) for this and the other projects it draws on.

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your choice. RustySky is not affiliated with OpenAI.
