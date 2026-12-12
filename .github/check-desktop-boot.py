#!/usr/bin/env python3
"""Boot the default GUI entry on a disposable, offline QEMU machine."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from PIL import Image, ImageChops, ImageOps, ImageStat


def command(vm, name, **args):
    vm.stdin.write(json.dumps({"execute": name, "arguments": args}) + "\n")
    vm.stdin.flush()
    for line in vm.stdout:
        result = json.loads(line)
        if "return" in result:
            return result["return"]
        if "error" in result:
            raise RuntimeError(result["error"])
    raise RuntimeError("QEMU stopped before the GUI appeared")


def matches_wallpaper(screen, wallpaper):
    ref = ImageOps.fit(wallpaper, screen.size)
    box = (0, 48, screen.width, screen.height)
    difference = ImageChops.difference(ref, screen).crop(box)
    return max(ImageStat.Stat(difference).mean) < 6


def check(vm, directory, edition):
    results = Path("screens") / edition
    results.mkdir(parents=True, exist_ok=True)
    wallpaper = Image.open("assets/mahi-wallpaper.png").convert("RGB")
    command(vm, "qmp_capabilities")
    start = time.monotonic()
    terminal = None
    last_seen = ""
    while time.monotonic() - start < 300:
        time.sleep(3)
        frame = directory / "frame.ppm"
        command(vm, "screendump", filename=str(frame))
        screen = Image.open(frame).convert("RGB")
        elapsed = int(time.monotonic() - start)
        screen.save(results / "current.png")
        if elapsed < 28:
            screen.save(results / f"boot-{elapsed:02}.png")
        if elapsed < 12:
            continue
        if edition == "installer":
            last_seen = subprocess.check_output(
                ["tesseract", str(frame), "stdout", "--psm", "11"], text=True, stderr=subprocess.DEVNULL
            ).lower()
            if ("welcome" in last_seen or "installer" in last_seen) and any(
                    word in last_seen for word in ("location", "partitions", "keyboard", "summary")):
                screen.save(results / "installer.png")
                print(f"Calamares wizard visible at {elapsed}s", flush=True)
                return
            continue
        if terminal is not None:
            # Sample the screen for a window in the configured QTerminal background colour.
            samples = screen.resize((160, 100), Image.Resampling.NEAREST)
            if sum(rgb == (6, 21, 30) for rgb in samples.getdata()) > 1280:
                screen.save(results / "qterminal.png")
                print(f"QTerminal opened with the MAHI colour scheme at {elapsed}s", flush=True)
                return
        if (terminal is None or elapsed - terminal >= 20) and matches_wallpaper(screen, wallpaper):
            screen.save(results / "desktop.png")
            print(f"MAHI wallpaper visible at {elapsed}s. Opening QTerminal.", flush=True)
            command(vm, "human-monitor-command", **{"command-line": "sendkey ctrl-alt-t"})
            terminal = elapsed
    if last_seen:
        print("Last screen:", last_seen[:450])
    raise RuntimeError(f"Could not confirm the {edition} GUI. Check the screen captures.")


def main(iso, edition):
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        disk = work / "blank.raw"
        with disk.open("wb") as f:
            f.truncate(32 * 1024**3)
        kvm = os.access("/dev/kvm", os.R_OK | os.W_OK)
        options = ["-enable-kvm", "-cpu", "host"] if kvm else ["-accel", "tcg", "-cpu", "max"]
        with subprocess.Popen([
            "qemu-system-x86_64", *options, "-smp", "2", "-m", "3072",
            "-vga", "std", "-display", "none", "-nic", "none", "-no-reboot",
            "-qmp", "stdio", "-serial", "none", "-boot", "d", "-cdrom", iso,
            "-drive", f"file={disk},format=raw,if=virtio,snapshot=on",
        ], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as vm:
            try:
                check(vm, work, edition)
            finally:
                vm.terminate()


if __name__ == "__main__":
    main(*sys.argv[1:])
