"""
Human-Professional Keyboard, Mouse, Vision & Kill-Switch Engine for ماہی Assistant.
Features:
  - Cubic Bezier curved mouse paths with Fitts's-law velocity & micro-overshoot correction
  - 40-120ms pre-click hesitation & 35-95ms natural typing cadence (English & Roman Urdu)
  - Clipboard-preserving UTF-8 injection (xclip + Ctrl+V) for اردو (Urdu) script
  - X11 perception via scrot/PIL screenshots, wmctrl/xdotool geometry, & eng+urd Tesseract OCR
  - Emergency Kill-Switch: Ctrl+Alt+K (flag file /tmp/mahi-agent-kill) OR top-left corner (0,0)
  - Gracefully disables all X11 automation in Pure CLI / Headless mode.
"""
from __future__ import annotations

import math
import os
import random
import shutil
import subprocess
import tempfile
import threading
import time
from dataclasses import dataclass
from pathlib import Path

KILL_SWITCH_FILE = Path("/tmp/mahi-agent-kill")
CORNER_FAILSAFE_PX = 4


class KillSwitchTriggered(RuntimeError):
    """Raised immediately when Ctrl+Alt+K or top-left (0,0) corner fail-safe fires."""


def is_gui_available() -> bool:
    return bool(os.environ.get("DISPLAY")) and bool(shutil.which("xdotool"))


def trigger_kill_switch() -> None:
    KILL_SWITCH_FILE.write_text(str(time.time()), encoding="utf-8")


def clear_kill_switch() -> None:
    try:
        KILL_SWITCH_FILE.unlink(missing_ok=True)
    except OSError:
        pass


def is_in_failsafe_corner(x: int, y: int, threshold: int = CORNER_FAILSAFE_PX) -> bool:
    return x <= threshold and y <= threshold


def fitts_duration(distance_px: float, target_width_px: float = 36.0) -> float:
    """Compute human-like Fitts's-law movement duration in seconds."""
    d = max(1.0, float(distance_px))
    w = max(8.0, float(target_width_px))
    index_of_difficulty = math.log2(d / w + 1.0)
    base = 0.08 + 0.085 * index_of_difficulty
    return max(0.09, min(1.15, base))


def compute_overshoot_point(
    start: tuple[float, float],
    target: tuple[float, float],
    overshoot_px: float,
) -> tuple[float, float]:
    dx = target[0] - start[0]
    dy = target[1] - start[1]
    dist = math.hypot(dx, dy)
    if dist < 1.0:
        return target
    ux, uy = dx / dist, dy / dist
    return (target[0] + ux * overshoot_px, target[1] + uy * overshoot_px)


def generate_bezier_path(
    start: tuple[float, float],
    end: tuple[float, float],
    steps: int = 32,
    curvature: float = 0.22,
    rng: random.Random | None = None,
) -> list[tuple[int, int]]:
    """Generate a smooth cubic Bezier trajectory with ease-in-out velocity sampling."""
    r = rng or random
    x0, y0 = float(start[0]), float(start[1])
    x3, y3 = float(end[0]), float(end[1])
    dx, dy = x3 - x0, y3 - y0
    dist = math.hypot(dx, dy)

    if steps < 2 or dist < 1.0:
        return [(int(round(x0)), int(round(y0))), (int(round(x3)), int(round(y3)))]

    # Perpendicular vector for subtle natural hand arc
    px, py = -dy / dist, dx / dist
    arc_mag = dist * curvature * r.uniform(-1.0, 1.0)
    x1 = x0 + dx * r.uniform(0.22, 0.38) + px * arc_mag
    y1 = y0 + dy * r.uniform(0.22, 0.38) + py * arc_mag
    x2 = x0 + dx * r.uniform(0.62, 0.78) + px * (arc_mag * 0.55)
    y2 = y0 + dy * r.uniform(0.62, 0.78) + py * (arc_mag * 0.55)

    pts: list[tuple[int, int]] = []
    for i in range(steps + 1):
        u = i / float(steps)
        # Smoothstep ease-in-out velocity profile (accelerates then decelerates smoothly)
        t = u * u * (3.0 - 2.0 * u)
        mt = 1.0 - t
        bx = (mt**3) * x0 + 3 * (mt**2) * t * x1 + 3 * mt * (t**2) * x2 + (t**3) * x3
        by = (mt**3) * y0 + 3 * (mt**2) * t * y1 + 3 * mt * (t**2) * y2 + (t**3) * y3
        pts.append((int(round(bx)), int(round(by))))
    pts[0] = (int(round(x0)), int(round(y0)))
    pts[-1] = (int(round(x3)), int(round(y3)))
    return pts


def contains_non_ascii(text: str) -> bool:
    return any(ord(ch) > 127 for ch in text)


@dataclass
class WindowInfo:
    title: str
    geometry: str


class HumanController:
    """Thread-safe X11 motor & perception controller with emergency kill-switch."""

    def __init__(self, stop_event: threading.Event | None = None) -> None:
        self.stop_event = stop_event or threading.Event()
        self.enabled = is_gui_available()
        self._last_capture: str | None = None

    def check_kill_switch(self) -> None:
        if self.stop_event.is_set() or KILL_SWITCH_FILE.exists():
            self.stop_event.set()
            raise KillSwitchTriggered("Emergency Kill-Switch activated (Ctrl+Alt+K).")
        if self.enabled:
            mx, my = self.get_mouse_position()
            if is_in_failsafe_corner(mx, my):
                self.stop_event.set()
                raise KillSwitchTriggered("Emergency Kill-Switch activated: cursor moved to top-left corner (0,0).")

    def get_screen_size(self) -> tuple[int, int]:
        if not self.enabled:
            return (1280, 720)
        try:
            out = subprocess.check_output(["xdotool", "getdisplaygeometry"], text=True, timeout=3).strip()
            w_s, h_s = out.split()
            return (int(w_s), int(h_s))
        except Exception:
            return (1280, 720)

    def get_mouse_position(self) -> tuple[int, int]:
        if not self.enabled:
            return (640, 360)
        try:
            out = subprocess.check_output(["xdotool", "getmouselocation", "--shell"], text=True, timeout=2)
            vals: dict[str, int] = {}
            for line in out.splitlines():
                if "=" in line:
                    k, v = line.split("=", 1)
                    if k in ("X", "Y"):
                        vals[k] = int(v)
            return (vals.get("X", 640), vals.get("Y", 360))
        except Exception:
            return (640, 360)

    def get_active_windows(self) -> list[WindowInfo]:
        if not self.enabled or not shutil.which("wmctrl"):
            return []
        try:
            out = subprocess.check_output(["wmctrl", "-lG"], text=True, timeout=3)
            windows: list[WindowInfo] = []
            for line in out.splitlines():
                parts = line.split(None, 7)
                if len(parts) >= 8:
                    geom = f"{parts[2]},{parts[3]} {parts[4]}x{parts[5]}"
                    windows.append(WindowInfo(title=parts[7], geometry=geom))
            return windows
        except Exception:
            return []

    def capture_screenshot(self) -> str:
        """Capture current X11 screen to a temporary PNG path."""
        self.check_kill_switch()
        if not self.enabled:
            raise RuntimeError("Screenshot unavailable in Pure CLI mode (no DISPLAY).")
        out_path = os.path.join(tempfile.gettempdir(), f"mahi_screen_{int(time.time() * 1000)}.png")
        if shutil.which("scrot"):
            subprocess.run(["scrot", "-o", out_path], check=True, timeout=10)
        else:
            from PIL import ImageGrab

            img = ImageGrab.grab()
            img.save(out_path, "PNG")
        self._last_capture = out_path
        return out_path

    def ocr_screen(self, image_path: str | None = None, langs: str = "eng+urd") -> str:
        """Run English + Urdu Tesseract OCR over the screen."""
        self.check_kill_switch()
        if not shutil.which("tesseract"):
            return ""
        img = image_path or self.capture_screenshot()
        try:
            out = subprocess.check_output(
                ["tesseract", img, "stdout", "-l", langs, "--psm", "6"],
                text=True,
                stderr=subprocess.DEVNULL,
                timeout=20,
            )
            return out.strip()
        except Exception:
            # Fallback to English only if Urdu traineddata is missing
            try:
                return subprocess.check_output(
                    ["tesseract", img, "stdout", "-l", "eng", "--psm", "6"],
                    text=True,
                    stderr=subprocess.DEVNULL,
                    timeout=20,
                ).strip()
            except Exception:
                return ""

    def move_mouse(self, target_x: int, target_y: int) -> None:
        self.check_kill_switch()
        if not self.enabled:
            raise RuntimeError("Mouse control disabled in Pure CLI mode.")

        start = self.get_mouse_position()
        target = (int(target_x), int(target_y))
        dist = math.hypot(target[0] - start[0], target[1] - start[1])
        duration = fitts_duration(dist)

        # Micro-overshoot + smooth corrective glide on longer moves
        if dist > 140:
            overshoot = compute_overshoot_point(start, target, random.uniform(4.0, 11.0))
            steps_main = max(16, int(duration * 60))
            path_main = generate_bezier_path(start, overshoot, steps=steps_main)
            step_sleep = (duration * 0.85) / max(1, len(path_main))
            for px, py in path_main:
                self.check_kill_switch()
                subprocess.run(["xdotool", "mousemove", "--sync", str(px), str(py)], check=False)
                time.sleep(step_sleep)
            # Corrective settle onto exact target
            path_fix = generate_bezier_path(overshoot, target, steps=6, curvature=0.06)
            for px, py in path_fix:
                self.check_kill_switch()
                subprocess.run(["xdotool", "mousemove", "--sync", str(px), str(py)], check=False)
                time.sleep(random.uniform(0.008, 0.016))
        else:
            steps = max(10, int(duration * 60))
            path = generate_bezier_path(start, target, steps=steps)
            step_sleep = duration / max(1, len(path))
            for px, py in path:
                self.check_kill_switch()
                subprocess.run(["xdotool", "mousemove", "--sync", str(px), str(py)], check=False)
                time.sleep(step_sleep)

    def click(self, x: int, y: int, button: int = 1, clicks: int = 1) -> None:
        self.move_mouse(x, y)
        # Human-like 40-120ms pre-click visual confirmation hesitation
        time.sleep(random.uniform(0.040, 0.120))
        self.check_kill_switch()
        if clicks == 2:
            subprocess.run(["xdotool", "click", "--repeat", "2", "--delay", "90", str(button)], check=True)
        else:
            subprocess.run(["xdotool", "click", str(button)], check=True)

    def scroll(self, clicks: int) -> None:
        self.check_kill_switch()
        if not self.enabled:
            raise RuntimeError("Scroll disabled in Pure CLI mode.")
        btn = "4" if clicks > 0 else "5"
        for _ in range(abs(int(clicks))):
            self.check_kill_switch()
            subprocess.run(["xdotool", "click", btn], check=True)
            time.sleep(random.uniform(0.03, 0.07))

    def hotkey(self, keys: str) -> None:
        self.check_kill_switch()
        if not self.enabled:
            raise RuntimeError("Hotkey disabled in Pure CLI mode.")
        subprocess.run(["xdotool", "key", "--clearmodifiers", keys], check=True)

    def _get_clipboard(self) -> bytes:
        try:
            return subprocess.check_output(["xclip", "-selection", "clipboard", "-o"], stderr=subprocess.DEVNULL, timeout=2)
        except Exception:
            return b""

    def _set_clipboard(self, data: bytes) -> None:
        proc = subprocess.Popen(["xclip", "-selection", "clipboard", "-i"], stdin=subprocess.PIPE)
        proc.communicate(input=data, timeout=3)

    def type_text(self, text: str) -> None:
        """
        Type English/Roman Urdu with 35-95ms natural cadence;
        for اردو / UTF-8 non-ASCII text, preserve clipboard & inject via xclip + Ctrl+V.
        """
        self.check_kill_switch()
        if not self.enabled:
            raise RuntimeError("Keyboard typing disabled in Pure CLI mode.")

        if contains_non_ascii(text) and shutil.which("xclip"):
            saved_clip = self._get_clipboard()
            try:
                self._set_clipboard(text.encode("utf-8"))
                time.sleep(0.045)
                self.check_kill_switch()
                subprocess.run(["xdotool", "key", "--clearmodifiers", "ctrl+v"], check=True)
                time.sleep(0.065)
            finally:
                self._set_clipboard(saved_clip)
            return

        # Natural 35-95ms human keystroke cadence for ASCII English / Roman Urdu
        for ch in text:
            self.check_kill_switch()
            if ch == "\n":
                subprocess.run(["xdotool", "key", "Return"], check=True)
            elif ch == "\t":
                subprocess.run(["xdotool", "key", "Tab"], check=True)
            else:
                subprocess.run(["xdotool", "type", "--delay", "0", "--", ch], check=True)
            time.sleep(random.uniform(0.035, 0.095))
