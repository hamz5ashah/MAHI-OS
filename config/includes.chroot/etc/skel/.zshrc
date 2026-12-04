# ==============================================================================
# ماہی — Power Zsh Configuration (Active in QTerminal and Pure CLI TTY1-TTY6)
# Ethereal Abyssal Teal & Luminous Ice-Cyan Two-Line Prompt
# ==============================================================================

# Load user's selected tri-lingual locale/direction if configured
[ -f "${HOME}/.config/mahi/lang.env" ] && source "${HOME}/.config/mahi/lang.env"

export EDITOR="nvim"
export VISUAL="nvim"
export PAGER="less -R"
export TERM="${TERM:-xterm-256color}"
export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:${HOME}/.local/bin"

# History & Ergonomics
HISTFILE="${HOME}/.zsh_history"
HISTSIZE=25000
SAVEHIST=25000
setopt HIST_IGNORE_ALL_DUPS HIST_REDUCE_BLANKS SHARE_HISTORY AUTO_CD INTERACTIVE_COMMENTS

# Completion engine
autoload -Uz compinit && compinit -d "${HOME}/.zcompdump"
zstyle ':completion:*' menu select
zstyle ':completion:*' matcher-list 'm:{a-zA-Z}={A-Za-z}'
zstyle ':completion:*' list-colors "${(s.:.)LS_COLORS}"

# Keybindings (Home/End/Delete/Ctrl+Arrows)
bindkey -e
bindkey '^[[H' beginning-of-line
bindkey '^[[F' end-of-line
bindkey '^[[3~' delete-char
bindkey '^[[1;5C' forward-word
bindkey '^[[1;5D' backward-word

# Two-line luminous cyan Kali-inspired prompt:
# ┌──(mahi㉿ماہی)-[~]
# └─$
setopt PROMPT_SUBST
PROMPT=$'%F{51}┌──(%F{87}%n%F{51}㉿%F{51}ماہی%F{51})-[%F{195}%~%F{51}]\n%F{51}└─%F{87}$%f '
RPROMPT=$'%F{37}[%*]%f'

# Plugins: Autosuggestions & Syntax Highlighting
[ -r /usr/share/zsh-autosuggestions/zsh-autosuggestions.zsh ] && \
    source /usr/share/zsh-autosuggestions/zsh-autosuggestions.zsh
ZSH_AUTOSUGGEST_HIGHLIGHT_STYLE='fg=244'

[ -r /usr/share/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh ] && \
    source /usr/share/zsh-syntax-highlighting/zsh-syntax-highlighting.zsh

# Core Dual GUI/CLI & Security Aliases
alias ll='ls -lah --color=auto'
alias la='ls -A --color=auto'
alias grep='grep --color=auto'
alias fm='ranger'
alias mon='btop'
alias wifi='nmtui'
alias v='nvim'
alias mode='mahi-mode'
alias lang='mahi-lang'
alias perf='perf-mode'
alias ai='mahi-agent'
alias burp='burpsuite-pro'
alias bcli='burp-cli'
alias cap='ws-cap'
alias sysinfo='command -v fastfetch >/dev/null 2>&1 && fastfetch || neofetch'
alias kill-ai='touch /tmp/mahi-agent-kill && echo "ماہی AI Kill-Switch triggered."'
alias ports='ss -tulnp'
alias myip='ip -brief -color addr'

# Display compact system identity banner on interactive login shells if available
if [[ -o login && -z "${MAHI_NO_BANNER:-}" ]]; then
    if command -v fastfetch >/dev/null 2>&1; then
        fastfetch 2>/dev/null || true
    elif command -v neofetch >/dev/null 2>&1; then
        neofetch 2>/dev/null || true
    fi
fi
