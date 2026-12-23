"""Run one upstream Freefall job using RustySky's provider, HUD and input gate.

The only transport is the child's stdin/stdout. No credentials or screen
capture API in this process. The host owns cancellation and the actual input.
"""
from __future__ import annotations

import asyncio
import base64
import json
import re
import sys
from collections import deque
from pathlib import Path

archive = Path(__file__).resolve().with_name("upstream.zip")
if not archive.is_file():
    raise SystemExit("The packaged Freefall engine is missing.")
sys.path.insert(0, str(archive))

from PIL import features
from freefall.act.events import HeldState
from freefall.act.executor import ExecResult
from freefall.brain.loop import Brain, BrainConfig
from freefall.brain.prompt import plain_note
from freefall.capture.ring import FrameRing
from freefall.clock import SessionClock
from freefall.commands import MUTATING, SHOW_VERBS, LineParser, format_command, quote
from freefall.providers.base import StreamTiming
from freefall.safety.acting import AgentActing
from freefall.safety.gate import SafetyGate
from freefall.safety.killswitch import KillSwitch
from freefall.types import DisplayGeometry, Frame


def emit(kind, **data):
    line = json.dumps(dict(type=kind, **data), ensure_ascii=False, separators=(",", ":"))
    sys.stdout.buffer.write(line.encode("utf-8") + b"\n")
    sys.stdout.buffer.flush()


def read():
    line = sys.stdin.buffer.readline(32 * 1024 * 1024)
    if not line.endswith(b"\n"):
        raise EOFError
    return json.loads(line)


class Pipe:
    """One model stream and one ordered action can be in flight concurrently."""

    def __init__(self):
        self.lock = asyncio.Lock()
        self.pending = {"stream": deque(), "result": deque()}

    async def receive(self, channel):
        while True:
            async with self.lock:
                if self.pending[channel]:
                    return self.pending[channel].popleft()
                message = await asyncio.to_thread(read)
                kind = message["type"]
                if kind not in ("delta", "end", "result"):
                    raise ValueError("Unexpected bridge message")
                target = "result" if kind == "result" else "stream"
                if target == channel:
                    return message
                self.pending[target].append(message)


HOST_PROMPT = """
The client is RustySky. Answer questions directly with say "..." and stop.
For questions about locations, explain and mark the visible control without
clicking. Only perform desktop actions when requested. If blocked, ask a
specific question with say and stop. Say and done use the user's language.
For a single click, send one click line followed by done. Never click the
same control again to check whether the first click worked.
Use drag, not hold or release. For drawings use box, circle, arrow, step or
label. Copying an image and accessibility element IDs are unavailable.
"""


class Provider:
    supports_images = True
    supports_audio_in = False

    def __init__(self, pipe, model, space):
        self.pipe = pipe
        self.name = model
        self.coordinate_space = space

    async def stream(self, messages, *, images, max_tokens):
        self.timing = StreamTiming()
        emit("plan", system=messages[0].content + HOST_PROMPT,
             context=messages[1].content, extra=[f.b64() for f in images[1:]])
        # Recognize plain replies, including prose alongside annotations.
        # Only the upstream Brain's dispatcher runs commands.
        frame = images[0]
        parser = LineParser(width=frame.width, height=frame.height, space=self.coordinate_space)
        only_marks = True
        while True:
            message = await self.pipe.receive("stream")
            if message["type"] == "end":
                self.timing.truncated = message.get("cut", False)
                break
            self.timing.mark_token()
            for line in parser.feed(message["text"]):
                only_marks &= getattr(line, "verb", "") in SHOW_VERBS
            yield message["text"]
        if not self.timing.truncated:
            for line in parser.flush():
                only_marks &= getattr(line, "verb", "") in SHOW_VERBS
            if only_marks and parser.prose:
                answer = "\n".join(parser.prose).replace("\r", "")
                yield "\nsay " + quote(answer) + "\n"
        self.timing.mark_done()


class Gate(SafetyGate):
    """Freefall denies stay denied. Native confirmation must happen in Rust."""

    async def finalize(self, cmd, verdict):
        verdict = await super().finalize(cmd, verdict)
        self.review = verdict.action == "confirm"
        return verdict


class Sink:
    def __init__(self, pipe, ring, clock, gate):
        self.pipe, self.ring, self.clock, self.gate = pipe, ring, clock, gate
        self.held = HeldState()
        self.killswitch = KillSwitch()
        self.cursor = None
        self.last_said = ""
        self.rejected = False
        self.acted = False
        self.defer_speech = False
        self.last_typed = None
        self.clicked = False
        self.click_changed = False

    def push(self, data):
        width, height = data["width"], data["height"]
        self.cursor = data.get("cursor")
        frame = Frame(base64.b64decode(data["jpeg"], validate=True), width, height, self.clock.now(),
                      display=DisplayGeometry(0, 0, 0, width, height, 1),
                      changed=data.get("changed", True))
        self.ring.push(frame, seq=data["seq"])

    def release_all(self):
        # This sink never holds or injects any input itself.
        return []

    def say(self, text):
        text = text.strip()
        if text and text != self.last_said:
            self.last_said = text
            emit("say", text=text)

    async def execute(self, cmd, frame):
        if cmd.verb in ("say", "answer"):
            if not self.defer_speech:
                self.say(cmd.args["text"])
            return ExecResult(cmd)
        if cmd.verb in ("note", "task", "done", "inspect"):
            return ExecResult(cmd)  # handled by Brain, including image crops
        # Freefall already converted any 0..1000 coordinates to frame pixels.
        emit("action", line=format_command(cmd), review=self.gate.review)
        result = await self.pipe.receive("result")
        posted = self.clock.now()
        if result.get("frame"):
            self.push(result["frame"])
        if result.get("stop"):
            self.killswitch.trigger("stopped by host")
        if result.get("ok") is not True:
            self.rejected = True
            return ExecResult(cmd, error=result.get("error") or "Host refused this step")
        if cmd.verb in ("click", "double"):
            self.clicked = True
            self.click_changed = bool((result.get("frame") or {}).get("changed"))
        if cmd.verb in MUTATING or cmd.verb == "move":
            self.acted = True
            self.last_typed = cmd.args["text"] if cmd.verb == "type" else None
        return ExecResult(cmd, posted_t=posted)


def single_click(task):
    """Recognize direct one-click instructions, including short follow-ups."""
    task = task.strip().casefold().rstrip(".!?, ")
    return bool(re.fullmatch(
        r"(?:(?:can|could|would) you )?(?:please )?(?:just )?(?:single[- ])?click "
        r"(?:on )?(?:it|this|that|there|(?:the|this|that) (?:\w+ ){0,3}"
        r"(?:button|link|icon|option|tab|box|checkbox|item|center))"
        r"(?: once)?(?: now)?(?: please)?", task))


def asks_or_blocked(text):
    text = text.strip().lower().replace("’", "'")
    return text.endswith(("?", "？")) or any(phrase in text for phrase in (
        "can't", "cannot", "couldn't", "unable", "not visible", "don't see", "not found",
        "need you", "please confirm", "already", "blocked",
    ))


class ClientBrain(Brain):
    """Adapt the upstream loop to this client's refusals and chat UI."""

    def refuses(self, cmd):
        # Block duplicate commands both within a stream and on later turns.
        # An explicit double click or a multi-step task has its own semantics.
        if self.single_click and cmd.verb in ("click", "double") and not self.cfg.guide:
            if self.executor.clicked or cmd.verb == "double" or cmd.args.get("count", 1) != 1:
                self._refused_turn = True
                self.feedback.append("Only one click was requested. Do not repeat a posted click.")
                return True
        # Keep RustySky's stricter rule for text. Do not wait for Freefall's
        # third-attempt cutoff before preventing a duplicate append.
        if (not self._refused_turn and cmd.verb == "type"
                and cmd.args["text"] == self.previous_typed
                and self._prev_actions == self._turn_actions + [cmd.as_written]):
            self._refused_turn = True
            self.feedback.append("That text was already typed. Check the field before continuing.")
        return super().refuses(cmd)

    def _stop_on_refused(self, cmd, why):
        if self.executor.rejected:
            # Suppress the rest of this batch. A focus-dependent command
            # after a refused click would otherwise land in the wrong app.
            self._refused_turn = True
            return
        super()._stop_on_refused(cmd, why)

    async def _turn(self, turn):
        sink = self.executor
        sink.rejected = False
        self.previous_typed = sink.last_typed
        sink.defer_speech = self.intent == "act" and not self.cfg.guide and not sink.acted
        self.spoken_before = len(self.said)
        result = await super()._turn(turn)
        if not result[0]:
            self._refused_turn = True
        spoken = self.said[self.spoken_before:]
        if sink.defer_speech and not self._refused_turn:
            # A promise or a drawing doesn't complete a desktop request.
            answer = spoken[-1] if spoken else self._done_summary or ""
            if sink.acted or asks_or_blocked(answer):
                for text in spoken:
                    sink.say(text)
            elif not self._inspected and (answer or self._drew):
                self._refused_turn = True
                self.feedback.append("No desktop action ran. Perform the requested action if safe, "
                                     "or ask a specific question with say and stop.")
        if self._refused_turn:
            self._showed = False
            self._done_summary = None
        # Some models omit done, then press the same toggle again on every
        # fresh frame. Acknowledge just the input the host actually posted.
        if (self.single_click and sink.clicked and sink.click_changed
                and not self.cfg.dry_run and not sink.rejected and not self._done_summary
                and self._turn_verbs <= {"click", "double", "move", "say", "done", "note"}):
            self._done_summary = sink.last_said or "Clicked once."
        return result

    def _asked(self):
        if self._refused_turn or self._inspected:
            return False
        # Freefall also supports longer answer cards and visual annotations.
        return super()._asked() or (not self._turn_mutated and len(self.said) > self.spoken_before)


async def run(start):
    mode = start["mode"]
    if mode not in ("standard", "guide", "step_confirm", "dry_run"):
        raise ValueError("Unknown mode")
    intent = start.get("intent", "other")
    cfg = BrainConfig(platform=start["platform"], coordinate_space=start["space"],
                      guide=mode == "guide" or intent == "explain", dry_run=mode == "dry_run",
                      max_turns=40, max_seconds=600, app_response_timeout_s=0.05,
                      app_client=True, draw=True, show_events=False,
                      replan_check=False, verify_done=False)
    pipe, ring, clock = Pipe(), FrameRing(), SessionClock()
    gate = Gate(platform=cfg.platform, live=False)
    sink = Sink(pipe, ring, clock, gate)
    sink.push(start["frame"])
    provider = Provider(pipe, start["model"], start["space"])
    brain = ClientBrain(provider=provider, decider=None, ring=ring, executor=sink,
                        gate=gate, clock=clock, config=cfg, printer=lambda _: None,
                        cursor=lambda: sink.cursor)
    brain.intent = intent
    brain.single_click = single_click(start["task"])
    if history := start.get("history"):
        brain.hints.append("Earlier in this session (reference only, do not replay): "
                           + " | ".join(plain_note(line) for line in history[-5:]))
    if intent == "act" and not cfg.guide:
        brain.hints.append(
            "The current task requests an action. Resolve 'it' or 'that' using the last exchange "
            "and check the current screenshot. For a clearly identified visible target, use the "
            "requested command directly. If ambiguous, ask which target. A description or drawing "
            "alone cannot perform an action."
        )
        if start["space"] == "norm1000":
            brain.hints.append("Use the 0 to 1000 grid for all coordinates, not the image pixel size. "
                               "Click the center of the requested target.")
    try:
        result = await brain.run(start["task"])
    finally:
        brain.tasks.close()
    if result.status in ("done", "asked"):
        summary = result.summary.strip()
        if (result.status == "asked" or summary in (sink.last_said, "answered", "done")
                or (sink.last_said and not sink.acted)
                or cfg.guide and brain._done_summary is None):
            summary = ""
        emit("finish", status=result.status, summary=summary, error="")
    else:
        # Never send raw provider errors, failed commands or private hints to the HUD.
        message = {
            "timeout": "Freefall reached the task time limit.",
            "max_turns": "Freefall reached the step limit.",
            "stopped": "Freefall stopped before completing the task.",
            "stuck": "Freefall stopped because the same steps made no progress.",
            "unverified": "Freefall could not verify the result.",
        }.get(result.status, "Freefall could not complete the request.")
        emit("finish", status="error", summary="", error=message)


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["--probe"]:
            if not features.check_codec("jpg"):
                raise SystemExit("Freefall needs Pillow JPEG support.")
            emit("ready", engine="freefall")
        else:
            initial = read()
            if initial["type"] != "start":
                raise ValueError("Expected job")
            asyncio.run(run(initial))
    except AgentActing:
        emit("finish", status="error", summary="", error="Freefall could not claim the desktop.")
    except (EOFError, BrokenPipeError):
        pass
    except Exception:
        emit("finish", status="error", summary="", error="Freefall failed to process this request.")
