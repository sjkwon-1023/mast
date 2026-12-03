#!/bin/bash
# 셸 보간 없이 인자로만 받는다: 셸 실행 파일, 고정 탭 ID, 초기 cwd.
set -eu
shell=$1
export MAST=1 MAST_TAB="$2" TERM=xterm-256color COLORTERM=truecolor
export MAST_TTY="$(/usr/bin/tty)"
export MAST_SHELL_PID=$$
export TERM_PROGRAM=mast BASH_SILENCE_DEPRECATION_WARNING=1
export MAST_CONFIG_PATH="${4:-}"
# 자동 재실행 opt-in. 정확한 1 만 켜고, 상속된 값은 지운다.
if [[ ${5-} == 1 ]]; then export MAST_AUTO_RESUME=1; else unset MAST_AUTO_RESUME; fi
export PATH="$HOME/.mast/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
# Finder 는 대화형 터미널의 UTF-8 locale 을 반드시 물려받지는 않는다.
if [[ -z ${LANG:-} && -z ${LC_ALL:-} && -z ${LC_CTYPE:-} ]]; then export LANG=en_US.UTF-8; fi
cd -- "$HOME"
if [[ -n $3 ]] && ! cd -- "$3" 2>/dev/null; then
  printf '\033[2m[mast] saved directory is unavailable; starting in $HOME\033[0m\n'
fi
# $6 은 테마다. 정확한 light 만 라이트이고 그 밖의 값·빈 값은 dark 다 (WSL 래퍼의 $4 와 같은 규칙).
# 두 테마의 색은 settings.ts 의 DARK_THEME·LIGHT_THEME 과 sink.rs 의 DARK_REPLY_*·LIGHT_REPLY_* 와 같아야 한다 (scripts/wsl/launch.sh 주석 참조).
if [[ ${6-} == light ]]; then
  colors='\033]10;#24292f\033\\\033]11;#ffffff\033\\'
else
  colors='\033]10;#cccccc\033\\\033]11;#1e1e1e\033\\'
fi
printf '\033]777;mast-started\007'"$colors"
case ${shell##*/} in
  zsh)
    export MAST_USER_ZDOTDIR_SET="${ZDOTDIR+x}" MAST_USER_ZDOTDIR="${ZDOTDIR:-$HOME}"
    export ZDOTDIR="$HOME/.mast/shell/zsh"
    exec "$shell" -il
    ;;
  bash) exec "$shell" --noprofile --rcfile "$HOME/.mast/shell/bashrc" -i ;;
  *) printf 'mast: supported shells are zsh and bash\n' >&2; exit 2 ;;
esac
