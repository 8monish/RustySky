"""Exercise the packaged Brain with a scripted host. No network or real input."""
import asyncio
import base64
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image


def frame(seq=1, changed=True):
    jpeg = io.BytesIO()
    Image.new("RGB", (200, 100), "white").save(jpeg, format="JPEG")
    return dict(width=200, height=100, seq=seq, changed=changed, cursor=[10, 10],
                jpeg=base64.b64encode(jpeg.getvalue()).decode("ascii"))


class BridgeTests(unittest.IsolatedAsyncioTestCase):
    async def launch(self, *args):
        # Isolate Freefall's per-user acting lock from any real session.
        with_home = tempfile.TemporaryDirectory()
        self.addCleanup(with_home.cleanup)
        self.child = await asyncio.create_subprocess_exec(
            sys.executable, "-I", "-u", Path(__file__).with_name("bridge.py"), *args,
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
            env=dict(os.environ, USERPROFILE=with_home.name, HOME=with_home.name),
        )
        self.addAsyncCleanup(self.close)

    async def close(self):
        if self.child.returncode is None:
            self.child.kill()
        await self.child.communicate()

    async def receive(self, kind):
        raw = await asyncio.wait_for(self.child.stdout.readline(), 8)
        self.assertTrue(raw, f"Expected {kind}, but the bridge closed")
        event = json.loads(raw)
        self.assertEqual(event["type"], kind)
        return event

    async def send(self, kind, **data):
        line = json.dumps(dict(type=kind, **data), ensure_ascii=False)
        self.child.stdin.write(line.encode("utf-8") + b"\n")
        await self.child.stdin.drain()

    async def start(self, intent="act", task="Click the button", mode="standard", space="norm1000"):
        await self.launch()
        await self.send("start", intent=intent, task=task, mode=mode, space=space,
                        frame=frame(), model="test", platform="windows", history=["Earlier turn"])
        plan = await self.receive("plan")
        self.assertIn(task, plan["context"])
        self.assertIn("Earlier turn", plan["context"])
        self.assertIn("click", plan["system"])
        self.assertEqual(plan["extra"], [])
        return plan

    async def reply(self, text, cut=False):
        await self.send("delta", text=text)
        await self.send("end", cut=cut)

    async def finish(self, status="done", summary=""):
        event = await self.receive("finish")
        self.assertEqual(event["status"], status)
        self.assertEqual(event["summary"], summary)
        self.assertEqual(bool(event["error"]), status == "error")
        self.assertEqual(await asyncio.wait_for(self.child.communicate(), 5), (b"", b""))
        self.assertEqual(self.child.returncode, 0)
        return event

    async def test_probe(self):
        await self.launch("--probe")
        self.assertEqual((await self.receive("ready"))["engine"], "freefall")

    async def test_dispatch_during_model_stream(self):
        plan = await self.start()
        self.assertIn("Cursor at: 50 100", plan["context"])
        await self.send("delta", text="cli")
        await self.send("delta", text="ck 500 500\n")
        click = await self.receive("action")  # host has not sent end
        self.assertEqual(click["line"], "click 100 50 left")
        self.assertFalse(click["review"])
        await self.send("delta", text='type "hello"\n')
        await self.send("result", ok=True, frame=frame(2))
        self.assertEqual((await self.receive("action"))["line"], 'type "hello"')
        await self.reply('done "Entered text"')  # end before the second result
        await self.send("result", ok=True, frame=frame(3))
        await self.finish(summary="Entered text")

    async def test_follow_up_click_finishes_after_one_post(self):
        await self.start(task="Click that button now.")
        await self.reply("click 500 500\n")
        await self.receive("action")
        await self.send("result", ok=True, frame=frame(2))
        await self.finish(summary="Clicked once.")

    async def test_automatic_replans_permission_requests_without_replaying_input(self):
        plan = await self.start(task="Click that button now.", mode="automatic")
        self.assertIn("without asking for permission", plan["context"])
        await self.reply('say "Would you like me to click it?"')
        self.assertIn("No input ran", (await self.receive("plan"))["context"])
        await self.reply('say "Please click it yourself."')
        await self.receive("plan")
        await self.reply("click 500 500\n")
        await self.receive("action")
        await self.send("result", ok=True, frame=frame(2))
        await self.finish(summary="Clicked once.")

    async def test_automatic_does_not_loop_on_unresolved_questions(self):
        await self.start(task="Click it now.", mode="automatic")
        for _ in range(2):
            await self.reply('say "Which control?"')
            await self.receive("plan")
        await self.reply('say "Which one?"')
        await self.finish(summary="The model could not resolve the next step. No input ran.")

    async def test_automatic_resumes_remaining_work_after_first_click(self):
        await self.start(task="Click the button, then type hi", mode="automatic")
        await self.reply("click 500 500\n")
        await self.receive("action")
        await self.send("result", ok=True, frame=frame(2))
        await self.receive("plan")
        await self.reply('say "Shall I type hi now?"')
        self.assertIn("Never repeat posted actions", (await self.receive("plan"))["context"])
        await self.reply('type "hi"\ndone "Typed hi."')
        self.assertEqual((await self.receive("action"))["line"], 'type "hi"')
        await self.send("result", ok=True, frame=frame(3))
        await self.finish(summary="Typed hi.")

    async def test_one_click_cannot_be_repeated_in_the_same_stream(self):
        await self.start(task="Click it.")
        await self.reply("click 500 500\nclick 500 500\n")
        await self.receive("action")
        await self.send("result", ok=True, frame=frame(2))
        await self.finish(summary="Clicked once.")

    async def test_explicit_two_step_click_is_preserved(self):
        await self.start(task="Click the button, then click the next option.")
        await self.reply('click 500 500\nclick 300 250\ndone "Both"')
        await self.receive("action")
        await self.send("result", ok=True, frame=frame(2))
        await self.receive("action")
        await self.send("result", ok=True, frame=frame(3))
        await self.finish(summary="Both")

    async def test_plain_prose(self):
        await self.start("other", "Can you read this?")
        await self.reply('“Hello” — 你好!\nSecond line.')
        # Freefall's command parser normalizes typographic quotation marks.
        self.assertEqual((await self.receive("say"))["text"], '"Hello" — 你好!\nSecond line.')
        await self.finish("asked")

    async def test_spoken_answer_does_not_need_a_second_summary(self):
        await self.start("other", "What color?")
        await self.reply('say "Blue"\ndone "The button is blue"')
        self.assertEqual((await self.receive("say"))["text"], "Blue")
        await self.finish()

    async def test_explain_cannot_click(self):
        await self.start("explain", "Where is the button?")
        await self.reply("click 500 500")
        self.assertIn("guide", (await self.receive("plan"))["context"].lower())
        await self.reply("box 100 200 300 400\nLook in the highlighted area.")
        self.assertEqual((await self.receive("action"))["line"], "box 20 20 60 40")
        await self.send("result", ok=True, frame=None)
        self.assertEqual((await self.receive("say"))["text"], "Look in the highlighted area.")
        await self.finish()

    async def test_inspect_and_answer(self):
        await self.start("other", "Read this label", "guide", "pixels")
        await self.reply("inspect 20 20 20 20")
        extra, = (await self.receive("plan"))["extra"]
        with Image.open(io.BytesIO(base64.b64decode(extra))) as crop:
            self.assertEqual(crop.size, (80, 80))
        await self.reply('answer "Edit"')
        self.assertEqual((await self.receive("say"))["text"], "Edit")
        await self.finish()

    async def test_truncated_line_never_runs(self):
        await self.start()
        await self.reply("click 500 5", cut=True)
        self.assertIn("cut", (await self.receive("plan"))["context"])
        await self.reply('say "Which button?"')
        self.assertEqual((await self.receive("say"))["text"], "Which button?")
        await self.finish("asked")

    async def test_refused_step_discards_following_commands(self):
        await self.start()
        await self.reply('click 500 500\ntype "wrong window"\ndone "Finished"')
        await self.receive("action")
        await self.send("result", ok=False, error="Unknown control")
        self.assertIn("Unknown control", (await self.receive("plan"))["context"])
        await self.reply('click 250 500\ndone "Clicked"')
        self.assertEqual((await self.receive("action"))["line"], "click 50 50 left")
        await self.send("result", ok=True, frame=frame(2))
        await self.finish(summary="Clicked")

    async def test_native_review_and_stop(self):
        await self.start(task="Close this window")
        await self.reply('press ctrl+w\ntype "wrong window"\ndone "Closed"')
        self.assertTrue((await self.receive("action"))["review"])
        await self.send("result", ok=False, error="private reason", stop=True)
        self.assertNotIn("private reason", (await self.finish("error"))["error"])

    async def test_unchanged_click_does_not_finish(self):
        await self.start(space="pixels")
        await self.reply('click 88 50\ndone "Clicked"')
        self.assertEqual((await self.receive("action"))["line"], "click 88 50 left")
        await self.send("result", ok=True, frame=frame(2, False))
        self.assertIn("No visible screen change", (await self.receive("plan"))["context"])
        await self.reply('say "I cannot see a change."')
        await self.receive("say")
        await self.finish("asked")

    async def test_duplicate_append_is_blocked(self):
        await self.start(task="Type hello")
        await self.reply('type "hello"')
        await self.receive("action")
        await self.send("result", ok=True, frame=frame(2))
        await self.receive("plan")
        await self.reply('type "hello"\ndone "Done"')
        self.assertIn("already typed", (await self.receive("plan"))["context"])
        await self.reply('done "Typed once"')
        await self.finish(summary="Typed once")

    async def test_no_false_action_and_no_duplicate_summary(self):
        await self.start()
        await self.reply("I clicked it.")
        self.assertIn("No desktop action ran", (await self.receive("plan"))["context"])
        await self.reply('click 500 500\nsay "Clicked"\ndone "Clicked"')
        await self.receive("action")
        await self.send("result", ok=True, frame=frame(2))
        self.assertEqual((await self.receive("say"))["text"], "Clicked")
        await self.finish()


if __name__ == "__main__":
    unittest.main()
