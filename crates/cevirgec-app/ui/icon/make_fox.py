#!/usr/bin/env python3
"""Makes ui/fox.slint, the animated fox, from fox-mascot.svg.

    python3 crates/cevirgec-app/ui/icon/make_fox.py

fox-mascot.svg is the app icon's fox, sitting, without its book. Every
shape has an id naming its part (tail-1, ear-left-2, arm-right-1, ...);
the part decides how the shape moves.

Slint's software renderer (used on every platform here) does not rotate or
scale elements, only moves them. So the fox turns its parts itself: every
part is a polygon, and each corner is rotated in Slint (sin/cos) around the
part's joint whenever an angle changes. Writing those formulas by hand would
be long and easy to get wrong; this script writes them from the drawing.

Run it after changing fox-mascot.svg, and commit fox.slint with it.
"""

import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SVG = HERE / "fox-mascot.svg"
OUT = HERE.parent / "fox.slint"

PARTS = ("tail", "body", "ear-left", "ear-right", "head", "happy-eyes", "arm-left", "arm-right")

# Joints, in the drawing's 512 x 512 coordinates.
TAIL_JOINT = (330.0, 440.0)
NECK = (256.0, 300.0)
EAR_LEFT_JOINT = (206.0, 160.0)
EAR_RIGHT_JOINT = (306.0, 160.0)
SHOULDER_LEFT = (238.0, 360.0)
SHOULDER_RIGHT = (274.0, 360.0)
# Open eyes: centres of the smiling eyes.
EYES = [(220.0, 204.0), (292.0, 204.0)]


def shapes(svg: str):
    """(part, element) for each shape, in drawing order."""
    out = []
    for element in re.findall(r"<path[^>]*>", svg):
        ident = re.search(r'id="([a-z-]+)-\d+"', element)
        if not ident or ident.group(1) not in PARTS:
            sys.exit(f"a shape without a known part id: {element[:60]}")
        out.append((ident.group(1), element))
    return out


def polygon(element: str):
    """Corners of an M/L/Z path, as (x, y) pairs."""
    d = re.search(r'\sd="([^"]+)"', element).group(1)
    if re.search(r"[^MLZ0-9.\s-]", d):
        sys.exit(f"only M, L and Z paths are supported: {d[:40]}")
    numbers = [float(n) for n in re.findall(r"-?\d+(?:\.\d+)?", d)]
    return list(zip(numbers[0::2], numbers[1::2]))


def fill(element: str) -> str:
    return re.search(r'fill="(#[0-9A-Fa-f]{6})"', element).group(1)


def num(v: float) -> str:
    return f"{v:.1f}"


def point(x: float, y: float) -> str:
    return "{ x: " + num(x) + ", y: " + num(y) + " }"


def moved(part: str, x: float, y: float) -> str:
    """The Slint expression for corner (x, y) of a part, after its moves."""
    p = point(x, y)
    if part == "tail":
        return f"root.turn({p}, {point(*TAIL_JOINT)}, root.tail-angle)"
    if part == "ear-left":
        inner = f"root.turn({p}, {point(*EAR_LEFT_JOINT)}, -root.ear-droop)"
        return f"root.turn({inner}, {point(*NECK)}, root.head-tilt)"
    if part == "ear-right":
        inner = f"root.turn({p}, {point(*EAR_RIGHT_JOINT)}, root.ear-droop)"
        return f"root.turn({inner}, {point(*NECK)}, root.head-tilt)"
    if part in ("head", "happy-eyes"):
        return f"root.turn({p}, {point(*NECK)}, root.head-tilt)"
    # Raised paws swing out and up, one each way.
    if part == "arm-left":
        return f"root.turn({p}, {point(*SHOULDER_LEFT)}, root.paw-raise)"
    if part == "arm-right":
        return f"root.turn({p}, {point(*SHOULDER_RIGHT)}, -root.paw-raise)"
    return p


def commands(part: str, corners) -> str:
    if part == "body":
        # Never moves: a plain string.
        first, *rest = corners
        return '"M ' + " ".join(
            [f"{num(first[0])} {num(first[1])}"] + [f"L {num(x)} {num(y)}" for x, y in rest]
        ) + ' Z"'
    pieces = []
    for i, (x, y) in enumerate(corners):
        pieces.append(f'"{"M" if i == 0 else "L"} " + root.at({moved(part, x, y)})')
    return "\n            + ".join(pieces) + ' + " Z"'


def path(element: str, part: str) -> str:
    corners = polygon(element)
    ident = re.search(r'id="([^"]+)"', element).group(1)
    head = "if root.happy-eyes: " if part == "happy-eyes" else ""
    # Moving parts are written in tenths of a unit (see `at`).
    view = 512 if part == "body" else 5120
    return f"""    // {ident}
    {head}Path {{
        width: 100%;
        height: 100%;
        viewbox-width: {view};
        viewbox-height: {view};
        fill: {fill(element)};
        commands: {commands(part, corners)};
    }}
"""


def main():
    drawing = []
    all_shapes = shapes(SVG.read_text())
    # Open eyes go on the head: right after its last shape.
    last_head = max(i for i, (part, _) in enumerate(all_shapes) if part in ("head", "happy-eyes"))
    for i, (part, element) in enumerate(all_shapes):
        drawing.append(path(element, part))
        if i == last_head:
            drawing.append(open_eyes())
    OUT.write_text(TEMPLATE.replace("@DRAWING@", "\n".join(drawing)))
    print(f"wrote {OUT}")


def open_eyes() -> str:
    out = []
    for n, (x, y) in enumerate(EYES):
        out.append(f"""    // open eye {n + 1}: an ellipse, squashed to blink
    if !root.happy-eyes: Path {{
        width: 100%;
        height: 100%;
        viewbox-width: 5120;
        viewbox-height: 5120;
        fill: #1F2328;
        commands: root.eye(root.turn({point(x, y)}, {point(*NECK)}, root.head-tilt));
    }}
""")
    return "\n".join(out)


TEMPLATE = """// The fox that keeps the learner company in the course: it blinks, wags its
// tail, jumps for joy with its paws up, thinks and comforts.
//
// GENERATED by ui/icon/make_fox.py from ui/icon/fox-mascot.svg: change those,
// not this file. The software renderer cannot rotate elements, so each part
// is turned here corner by corner (see make_fox.py).

struct FoxPoint {
    x: float,
    y: float,
}

export component Fox inherits Rectangle {
    // "idle", "happy", "thinking", "sad" (comforting after a wrong answer)
    // or "talking" (with `say`).
    in property <string> mood: "idle";
    // A speech bubble beside the fox; empty for none.
    in property <string> say;
    // No blinking or wagging by itself (for still pictures).
    in property <bool> still;

    // The pose. `mood` drives it; the snapshot tool sets it directly.
    in-out property <angle> tail-angle;
    in-out property <angle> head-tilt;
    in-out property <angle> ear-droop;
    in-out property <float> eye-open: 1;
    in-out property <bool> happy-eyes;
    in-out property <length> jump;
    // Front paws: 0 down, up to about 140deg raised.
    in-out property <angle> paw-raise;

    // A still fox takes its pose at once.
    animate tail-angle { duration: root.still ? 0ms : 180ms; easing: ease-in-out; }
    animate head-tilt { duration: root.still ? 0ms : 260ms; easing: ease-in-out; }
    animate ear-droop { duration: root.still ? 0ms : 260ms; easing: ease-in-out; }
    animate eye-open { duration: root.still ? 0ms : 70ms; }
    animate jump { duration: root.still ? 0ms : 200ms; easing: ease-out; }
    animate paw-raise { duration: root.still ? 0ms : 220ms; easing: ease-out; }

    property <int> wags-left;
    property <int> ticks;
    property <bool> blinking;
    property <bool> landing;

    // The fox's corners are in the icon's 512 x 512 units.
    pure function turn(p: FoxPoint, joint: FoxPoint, a: angle) -> FoxPoint {
        let dx = p.x - joint.x;
        let dy = p.y - joint.y;
        return {
            x: joint.x + dx * cos(a) - dy * sin(a),
            y: joint.y + dx * sin(a) + dy * cos(a),
        };
    }

    // A corner for a path's commands, in tenths of a unit (the moving parts'
    // viewbox is 5120). Whole numbers on purpose: Slint writes fractions the
    // way the user's language does ("202,4" in Turkish), which the path
    // parser cannot read.
    pure function at(p: FoxPoint) -> string {
        return "\\{Math.round(p.x * 10)} \\{Math.round(p.y * 10)}";
    }

    // An open eye as two half ellipses; eye-open 0..1 squashes it.
    pure function eye(c: FoxPoint) -> string {
        let x = Math.round(c.x * 10);
        let y = Math.round(c.y * 10);
        let rx = 90;
        // Shut, it is still there: a thin line.
        let ry = Math.max(14, Math.round(120 * root.eye-open));
        return "M \\{x - rx} \\{y} A \\{rx} \\{ry} 0 1 0 \\{x + rx} \\{y} A \\{rx} \\{ry} 0 1 0 \\{x - rx} \\{y} Z";
    }

    public function wag(times: int) {
        root.wags-left = times;
        root.tail-angle = 12deg;
    }

    public function blink() {
        root.eye-open = 0;
        root.blinking = true;
    }

    function pose() {
        root.happy-eyes = root.mood == "happy";
        root.head-tilt = root.mood == "thinking" ? 9deg : root.mood == "sad" ? -5deg : 0deg;
        root.ear-droop = root.mood == "sad" ? 24deg : root.mood == "thinking" ? 6deg : 0deg;
        root.paw-raise = root.mood == "happy" ? 135deg : 0deg;
        if (root.mood == "happy" && !root.still) {
            root.jump = -28px;
            root.landing = true;
            root.wag(6);
        }
    }

    init => { root.pose(); }
    changed mood => { root.pose(); }

    // Wagging: the tail swings until wags-left runs out.
    Timer {
        interval: 190ms;
        running: root.wags-left > 0;
        triggered => {
            root.wags-left -= 1;
            root.tail-angle = root.wags-left == 0 ? 0deg : Math.mod(root.wags-left, 2) == 0 ? 12deg : -8deg;
        }
    }
    // Back down after a jump.
    Timer {
        interval: 210ms;
        running: root.landing;
        triggered => {
            root.jump = 0;
            root.landing = false;
        }
    }
    // Eyes open again after a blink.
    Timer {
        interval: 140ms;
        running: root.blinking;
        triggered => {
            root.eye-open = 1;
            root.blinking = false;
        }
    }
    // Now and then, when nothing else happens: a blink, a little wag.
    Timer {
        interval: 1s;
        running: !root.still;
        triggered => {
            root.ticks += 1;
            if (Math.mod(root.ticks, 5) == 0 && !root.happy-eyes) {
                root.blink();
            }
            if (Math.mod(root.ticks, 13) == 0 && root.wags-left == 0) {
                root.wag(3);
            }
        }
    }

    Rectangle {
        y: root.jump;
        width: 100%;
        height: 100%;

@DRAWING@
    }

    // What the fox says, above its head.
    if root.say != "": Rectangle {
        x: parent.width * 0.55;
        y: -bubble.preferred-height - 4px;
        width: min(260px, bubble.preferred-width + 24px);
        height: bubble.preferred-height + 16px;
        border-radius: 12px;
        background: #FFFFFF;
        border-width: 1px;
        border-color: #E6E1D6;
        bubble := Text {
            x: 12px;
            y: 8px;
            width: parent.width - 24px;
            text: root.say;
            wrap: word-wrap;
            font-size: 14px;
            color: #1F2328;
        }
    }
    // Thinking: three dots in a cloud.
    if root.mood == "thinking": Rectangle {
        x: parent.width * 0.72;
        y: parent.height * 0.02;
        width: 44px;
        height: 24px;
        border-radius: 12px;
        background: #FFFFFF;
        border-width: 1px;
        border-color: #E6E1D6;
        Text {
            text: "···";
            horizontal-alignment: center;
            vertical-alignment: center;
            font-size: 16px;
            color: #5F6368;
        }
    }
}
"""

if __name__ == "__main__":
    main()
