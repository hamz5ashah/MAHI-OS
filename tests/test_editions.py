"""Check the files actually staged for the two media, without root or a chroot."""
import configparser
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[1]
CHROOT = ROOT / "config/includes.chroot"
CONFIG = CHROOT / "etc/skel/.config"
XFCE = CONFIG / "xfce4/xfconf/xfce-perchannel-xml"


class EditionTests(unittest.TestCase):
    def test_build_arguments(self):
        for args, env in ((["other"], {}), (["all"], {"ISO_OUTPUT": "one.iso"}), (["live", "installer"], {})):
            result = subprocess.run(["bash", "build.sh", *args], cwd=ROOT, env={**os.environ, **env}, capture_output=True)
            self.assertEqual(result.returncode, 2)

    @unittest.skipUnless(shutil.which("grub-mkfont") and shutil.which("grub-script-check"), "needs grub-common")
    def test_isolated_edition_trees(self):
        with tempfile.TemporaryDirectory() as tmp:
            for edition in ("installer", "live"):
                work = Path(tmp, edition)
                work.mkdir()
                subprocess.run(["bash", "scripts/stage-edition.sh", edition, work], cwd=ROOT, check=True)
                config = work / "config"
                desktop = config / "includes.chroot"
                installer = edition == "installer"
                manifest = [p.read_text() for p in (config / "package-lists").glob("*.list.chroot")]
                self.assertEqual("calamares-settings-debian" in "\n".join(manifest), installer)
                self.assertEqual((config / "hooks/live/0400-calamares-branding.hook.chroot").exists(), installer)
                self.assertEqual((desktop / "usr/local/bin/mahi-trust-calamares-icon").exists(), installer)
                self.assertEqual((desktop / "etc/xdg/autostart/mahi-trust-calamares-icon.desktop").exists(), installer)
                self.assertFalse((desktop / "etc/skel/.config/autostart/mahi-installer.desktop").exists())
                self.assertTrue((desktop / "usr/share/backgrounds/mahi/mahi-wallpaper.png").is_file())
                for platform in ("grub-pc", "grub-efi"):
                    grub = config / "bootloaders" / platform
                    self.assertEqual((grub / "edition.cfg").read_bytes(),
                                     (ROOT / "config/editions" / (edition + ".cfg")).read_bytes())
                    for asset in ("background.png", "mahi-logo.png", "mahi.pf2"):
                        self.assertGreater((grub / "theme" / asset).stat().st_size, 0)
                    self.assertIn(b"MAHI Regular 18", (grub / "theme/mahi.pf2").read_bytes())

    @unittest.skipUnless(shutil.which("ffmpeg"), "needs ffmpeg")
    def test_video_compiles_with_real_logo_and_frame_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            env = {key: val for key, val in os.environ.items() if not key.startswith("PLYMOUTH_")}
            env["MAHI_CONFIG_DIR"] = tmp
            subprocess.run(["bash", "scripts/build-plymouth-from-video.sh"], cwd=ROOT, env=env, check=True)
            theme = Path(tmp, "includes.chroot/usr/share/plymouth/themes/mahi-boot")
            script = (theme / "mahi-boot.script").read_text()
            frames = sorted((theme / "frames").glob("frame_*.png"))
            self.assertGreater(len(frames), 1)
            self.assertEqual(frames[0].name, "frame_0001.png")
            self.assertNotEqual(frames[0].read_bytes(), frames[-1].read_bytes())
            self.assertIn(f"animation.frame > {len(frames)}", script)
            self.assertIn("Plymouth.SetRefreshRate(12)", script)
            self.assertNotIn("?", script)
            self.assertEqual((theme / "logo.png").read_bytes(), (ROOT / "assets/mahi-logo.png").read_bytes())

    def test_terminal_scheme_and_panel_plugins(self):
        ini = configparser.ConfigParser()
        ini.optionxform = str
        ini.read(CONFIG / "qterminal.org/qterminal.ini")
        self.assertEqual(ini["General"]["fontFamily"], "Fira Code")
        name = ini["General"]["colorScheme"]
        colors = configparser.ConfigParser()
        colors.read(CHROOT / f"usr/share/qtermwidget5/color-schemes/{name}.colorscheme")
        for base in ["Background", "Foreground", *(f"Color{i}" for i in range(8))]:
            for suffix in ("", "Intense"):
                rgb = colors[base + suffix]["Color"].split(",")
                self.assertEqual(len(rgb), 3)
                self.assertTrue(all(0 <= int(val) <= 255 for val in rgb))

        panel = ET.parse(XFCE / "xfce4-panel.xml")
        ids = [node.get("value") for node in panel.findall(".//property[@name='plugin-ids']/value")]
        plugins = {node.get("name")[7:]: node.get("value") for node in
                   panel.findall("./property[@name='plugins']/property")}
        self.assertEqual(set(ids), set(plugins))
        self.assertEqual(len(ids), len(plugins))
        self.assertIn("tasklist", plugins.values())
        self.assertNotIn("systemload", plugins.values())

    def test_desktop_uses_monitor_defaults_and_one_keyboard_backend(self):
        desktop = ET.parse(XFCE / "xfce4-desktop.xml")
        for i in range(4):
            path = desktop.find(f".//property[@name='monitor{i}']/property[@name='image-path']")
            self.assertEqual(path.get("value"), "/usr/share/backgrounds/mahi/mahi-wallpaper.png")
        self.assertIsNone(desktop.find(".//property[@name='last-image']"))
        self.assertFalse((CONFIG / "autostart/mahi-ibus.desktop").exists())
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            cmd = home / "setxkbmap"
            cmd.write_text('#!/bin/sh\nprintf "%s" "$*"\n')
            cmd.chmod(0o755)
            (home / ".config/mahi").mkdir(parents=True)
            for language, layouts in (("en", "us,pk"), ("ur", "pk,us"), ("roman-ur", "us,pk")):
                (home / ".config/mahi/lang").write_text(language)
                env = dict(os.environ, HOME=tmp, PATH=tmp + ":" + os.environ["PATH"], DISPLAY=":test")
                out = subprocess.check_output(["python3", CHROOT / "usr/local/bin/mahi-lang", "--keyboard"],
                                              text=True, env=env)
                self.assertIn("-layout " + layouts, out)
                self.assertIn("grp:alt_shift_toggle", out)
