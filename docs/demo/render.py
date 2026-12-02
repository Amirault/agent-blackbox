#!/usr/bin/env python3
"""Render docs/demo/demo.gif from docs/demo/demo-data.json (real recorded output).

demo-data.json holds what was recorded from three real, headless `claude -p --model haiku` runs
in a throwaway project (a 5-line cart.js with an off-by-one discount): the prompts, a verbatim
sentence from each final answer, and the real output of the agent-blackbox and jq commands shown
in the last scenes. This script replays them in a drawn terminal window: the window chrome, the
shell prompt, the syntax colours and the typing animation are a re-enactment, not a screen
recording.

Usage: python3 -m venv .venv && .venv/bin/pip install pillow && .venv/bin/python docs/demo/render.py
"""
import json
import textwrap
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).parent
DATA = json.loads((HERE / "demo-data.json").read_text())

W, H = 860, 480
# Terminal palette (dark, ANSI-like)
BG, TITLEBAR, FG = "#1b1d23", "#2b2e36", "#d4d7dd"
DIM, GREEN, BLUE, YELLOW = "#7d8590", "#7ee787", "#79b8ff", "#e3b341"
ORANGE, CYAN, MAGENTA, ORANGE_CC = "#ff9e64", "#56d4dd", "#d2a8ff", "#d97757"
PANEL = "#262a33"
FONT_PATHS = [
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/Monaco.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/dejavu/DejaVuSansMono.ttf",
]
FONT_FILE = next((p for p in FONT_PATHS if Path(p).exists()), None)
if FONT_FILE is None:
    raise SystemExit("render.py needs a monospace TrueType font: install DejaVu Sans Mono or Menlo")
font = ImageFont.truetype(FONT_FILE, 15)
small = ImageFont.truetype(FONT_FILE, 13)
CW = font.getlength("M")
LH = 21
LEFT, TOP = 22, 52
COLS = int((W - 2 * LEFT) / CW)


# --- tiny shell highlighter -------------------------------------------------------------
def highlight(text, in_quote=None, first=True):
    """Split one shell line into (text, colour) segments. Returns (segments, open_quote)."""
    segs, cur = [], ""
    first = first and in_quote is None
    quote = in_quote

    def flush(color):
        nonlocal cur
        if cur:
            segs.append((cur, color))
        cur = ""

    i = 0
    while i < len(text):
        ch = text[i]
        if quote:
            cur += ch
            if ch == quote:
                flush(ORANGE)
                quote = None
            i += 1
            continue
        if ch in "'\"":
            flush(FG)
            quote, cur = ch, ch
            i += 1
            continue
        if ch == " ":
            word = cur
            color = FG
            if word.startswith("-"):
                color = BLUE
            elif first and word:
                color, first = GREEN, False
            elif word in ("|", "&&", "\\"):
                color = MAGENTA
            flush(color)
            segs.append((" ", FG))
            i += 1
            continue
        cur += ch
        i += 1
    if quote:
        flush(ORANGE)
    else:
        color = FG
        if cur.startswith("-"):
            color = BLUE
        elif first and cur:
            color = GREEN
        elif cur in ("|", "&&", "\\"):
            color = MAGENTA
        flush(color)
    return segs, quote


def plain(text, color=FG):
    return {"segs": [(text, color)]}


class Scene:
    def __init__(self, title, step, caption):
        self.title, self.step, self.caption = title, step, caption
        self.lines, self.frames, self.quote = [], [], None

    # a "line" is {"segs": [(text, color)], "bg": optional panel colour, "note": optional}
    def draw(self, partial=None, cursor=False):
        img = Image.new("RGB", (W, H), BG)
        d = ImageDraw.Draw(img)
        d.rectangle([0, 0, W, 36], fill=TITLEBAR)
        for i, c in enumerate(["#ff5f56", "#ffbd2e", "#27c93f"]):
            d.ellipse([16 + i * 22, 13, 27 + i * 22, 24], fill=c)
        tw = small.getlength(self.title)
        d.text(((W - tw) / 2, 11), self.title, font=small, fill=DIM)
        y = TOP
        shown = self.lines + ([partial] if partial else [])
        for k, ln in enumerate(shown):
            if ln.get("bg"):
                d.rectangle([LEFT - 8, y - 2, W - LEFT + 8, y + LH - 3], fill=ln["bg"])
            x = LEFT
            for text, color in ln["segs"]:
                d.text((x, y), text, font=font, fill=color)
                x += CW * len(text)
            if ln.get("note"):
                d.text((x + 14, y + 1), ln["note"], font=small, fill=CYAN)
            if cursor and k == len(shown) - 1:
                d.rectangle([x + 1, y + 1, x + CW - 1, y + LH - 4], fill=FG)
            y += LH
        d.rectangle([0, H - 42, W, H], fill=TITLEBAR)
        badge = f" {self.step} "
        bw = small.getlength(badge)
        d.rounded_rectangle([18, H - 32, 18 + bw + 4, H - 10], radius=5, fill=ORANGE_CC)
        d.text((20, H - 29), badge, font=small, fill="#1b1d23")
        d.text((18 + bw + 16, H - 29), self.caption, font=small, fill=FG)
        return img

    def add(self, ms, cursor=False):
        self.frames.append((self.draw(cursor=cursor), ms))

    def push(self, ln, ms=250):
        self.lines.append(ln)
        self.add(ms)

    def type(self, make, text, step=4, ms=45):
        """Type `text`; `make(prefix_text)` builds the line for a prefix of it."""
        for n in range(step, len(text) + step, step):
            self.frames.append((self.draw(make(text[:n]), cursor=True), ms))
        self.lines.append(make(text))

    def type_shell(self, text, prompt=True, step=3, ms=45):
        quote = self.quote

        def make(prefix):
            segs, _ = highlight(prefix, quote, first=prompt)
            return {"segs": (shell_prompt() if prompt else []) + segs}

        self.type(make, text, step, ms)
        _, self.quote = highlight(text, quote, first=prompt)


def shell_prompt():
    return [("~/shop", BLUE), (" ", FG), ("(main)", MAGENTA), (" $ ", GREEN)]


def wrap(text, width):
    out = []
    for para in text.split("\n"):
        out += textwrap.wrap(para, width) or [""]
    return out


TOTAL = 6


def chat_scene(n, prompt, outcome):
    s = Scene("shop — claude", f"{n}/{TOTAL}", "Three ordinary agent sessions on the same project.")
    s.add(400)
    first = True
    for part in wrap(prompt, COLS - 6):
        prefix = "> " if first else "  "
        first = False

        def make(prefix_text, prefix=prefix):
            return {"segs": [(prefix, ORANGE_CC), (prefix_text, FG)], "bg": PANEL}

        s.type(make, part, step=6, ms=26)
    s.add(400)
    s.push(plain(""))
    for k, part in enumerate(wrap(outcome, COLS - 4)):
        s.push({"segs": [("● " if k == 0 else "  ", GREEN if k == 0 else FG), (part, FG)]}, 450)
    s.add(1300)
    return s


def shell_scene(n, caption, command_lines, output, colour_line):
    s = Scene("shop — -zsh", f"{n}/{TOTAL}", caption)
    s.frames.append((s.draw({"segs": shell_prompt()}, cursor=True), 500))
    for k, text in enumerate(command_lines):
        s.type_shell(text, prompt=(k == 0), step=4, ms=32)
    s.add(500)
    for text in output:
        text = text if len(text) <= COLS else text[: COLS - 1] + "…"
        s.push(colour_line(text), 380)
    s.push({"segs": shell_prompt()}, 1)
    s.add(2200, cursor=True)
    return s


def export_line(text):
    if text.startswith("wrote "):
        path, rest = text[6:].split(" ", 1)
        return {"segs": [("wrote ", DIM), (path, CYAN), (" " + rest, DIM)]}
    return {"segs": [(text, YELLOW)]}


def jq_line(text):
    time, sid, rest = text.split(" ", 2)
    return {"segs": [(time, DIM), (" ", FG), (sid, CYAN), (" ", FG), (rest, FG)]}


def build():
    scenes = [chat_scene(k + 1, DATA["prompts"][k], DATA["outcomes"][k]) for k in range(3)]
    scenes.append(shell_scene(
        4, "Later: every session of the store, one JSONL file each.",
        [DATA["export_command"]], DATA["export_output"], export_line))
    scenes.append(shell_scene(
        5, "Narrow it down: only the sessions that ran the tests.",
        DATA["grep_lines"], DATA["grep_output"], export_line))
    scenes.append(shell_scene(
        6, "Plain JSONL: every prompt and command of the three sessions, in order.",
        DATA["jq_lines"], DATA["jq_output"], jq_line))
    return scenes


def main():
    frames, durations = [], []
    for sc in build():
        for img, ms in sc.frames:
            frames.append(img)
            durations.append(ms)
    pal = [f.quantize(colors=64, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE) for f in frames]
    out = HERE / "demo.gif"
    pal[0].save(out, save_all=True, append_images=pal[1:], duration=durations, loop=0, optimize=True, disposal=1)
    print(f"wrote {out} ({out.stat().st_size // 1024} KB, {len(frames)} frames, {sum(durations) / 1000:.1f}s)")


if __name__ == "__main__":
    main()
