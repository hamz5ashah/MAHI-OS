#!/usr/bin/env bash
# ماہی ~/.xinitrc — Allows launching themed XFCE4 desktop directly from Pure CLI via `startx`
[ -f "${HOME}/.config/mahi/lang.env" ] && source "${HOME}/.config/mahi/lang.env"

export GTK_IM_MODULE=ibus
export QT_IM_MODULE=ibus
export XMODIFIERS=@im=ibus

# Configure Alt+Shift layout toggle (English US + Urdu Phonetic)
setxkbmap -layout "us,pk" -variant ",urd-phonetic" -option "grp:alt_shift_toggle" 2>/dev/null || true

# Start IBus daemon for Urdu & Roman Urdu -> اردو transliteration
if command -v ibus-daemon >/dev/null 2>&1; then
    ibus-daemon -drx &
fi

exec startxfce4
