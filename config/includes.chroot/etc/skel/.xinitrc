#!/bin/sh
[ ! -f "$HOME/.config/mahi/lang.env" ] || . "$HOME/.config/mahi/lang.env"
exec startxfce4
