# Security Policy

## Reporting a vulnerability

If you discover a security issue in RustySky (for example, credential leakage in logs/diagnostics, bypass of the destructive confirmation gate, unintended input injection during paused/terminated states, or overlay spoofing), please report it privately via GitHub Security Advisories on `https://github.com/8monish/rustysky/security/advisories/new` instead of opening a public issue.

## Security model and boundaries

RustySky is a desktop automation tool that observes the screen and injects mouse/keyboard input under user supervision:
- **Credentials**: API keys are loaded strictly from process environment variables or `~/.config/rustysky/env` and are redacted from debug output, logs, and diagnostics. Never place literal secrets in TOML config files.
- **Physical takeover & emergency stop**: Physical mouse movement over the deadband or keystrokes outside RustySky immediately transition a running session to `Paused` and release held synthetic inputs. Pressing `Escape` twice or clicking `Stop` locks the session (`Terminated`).
- **Action review** — Standard and Step Confirm use local confirmation for risky desktop actions. Timeouts discard the proposal. If the overlay cannot display confirmations, gated actions fail without applying input.
- **Automatic** — Locally typed requests can run even risky steps without interactive review when this mode is selected. This increases the impact of model mistakes and misleading screen content. A model cannot enable this mode through a tool call. Public IPC cannot relax the configured review level. Remote submissions and microphone input retain the Standard review floor.
- **Session data** — Local chat history can include personal information. Pattern filtering is incomplete. Saved history and memory notes are separate. A configured fallback can receive the screen, prompt and relevant context.
- **Persistent runs** — The local window sets the deadline and optional completion action. Verification passes cannot post desktop actions. The model judges completion and can be wrong. Sleep and shutdown are disabled by default and have a cancelable countdown.
- **No remote confirmation**: MCP tools and remote model responses cannot confirm, bypass, or clear a `Reviewing` gate.

## Official distribution channels

Official RustySky binaries, install scripts, and `SHA256SUMS` are published only from `https://github.com/8monish/rustysky` (GitHub Releases and `main`) and indexed at `https://github.com/8monish/rustysky`. Third-party download websites and community-maintained packages are unaffiliated; verify downloaded archives against the release `SHA256SUMS` on GitHub Releases before running them.

## Release files

Releases are built from the public source by GitHub Actions ([release.yml](.github/workflows/release.yml)). They are not signed with a developer certificate, so Windows and macOS warn before the first start. Compare a download with `SHA256SUMS` from the same release if you want to check that it is complete and unchanged.

## Privacy policy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

In practice, RustySky sends screenshots, audio, or text prompts strictly to the model endpoints explicitly configured by the user (local loopback/LAN servers or user-configured API providers). RustySky collects no analytics, telemetry, or crash reports of its own.

