# ماہی Asset Drop-In Pipeline

Place your custom brand assets in this directory before running `sudo ./build.sh`:

| File | Required? | Target Usage Inside `mahi.iso` |
|---|---|---|
| `mahi-logo.png` | Recommended (auto-generated fallback if omitted) | LightDM avatar/`.face`, XFCE Whisker Menu icon, `fastfetch` logo |
| `mahi-icon.png` | Optional (falls back to `mahi-logo.png`) | Clean mark without a wordmark, for small contexts: XDG notification icon, GRUB's 128×128 boot-menu icon |
| `mahi-wallpaper.png` | Recommended (auto-generated fallback if omitted) | XFCE4 desktop background across all 4 workspaces |
| `mahi-login.png` | Optional (falls back to `mahi-wallpaper.png`) | LightDM login-screen background & GRUB's full-screen background |
| `boot-animation.mp4` | Recommended (procedural `#5be2ff` on `#030e14` fallback if omitted) | Compiled into 24 FPS `1280x720` native Linux Plymouth boot splash (`mahi-boot`) |
| `burpsuite_pro.jar` | Optional (local PortSwigger drop-in) | Bundled directly into `/opt/burpsuite-pro/burpsuite_pro.jar` during ISO build |

Example Ubuntu/WSL2 commands:
```bash
cp /path/to/your/boot-animation.mp4 assets/boot-animation.mp4
cp /path/to/your/mahi-logo.png      assets/mahi-logo.png
cp /path/to/your/mahi-wallpaper.png assets/mahi-wallpaper.png
# Optional:
cp /path/to/your/mahi-icon.png      assets/mahi-icon.png
cp /path/to/your/mahi-login.png     assets/mahi-login.png
cp /path/to/burpsuite_pro.jar       assets/burpsuite_pro.jar
```
