# Rocky shell integration for bash: semantic prompt marks (OSC 133).
#
# Add to ~/.bashrc:
#   [[ "$TERM_PROGRAM" == rocky ]] && eval "$(rocky shell-integration bash)"
[[ $- == *i* ]] || return 0
[[ -n "${_rocky_si_loaded-}" ]] && return 0
_rocky_si_loaded=1
_rocky_si_running=0
_rocky_si_unused=()

_rocky_si_prompt() {
  local ret=$?
  if (( _rocky_si_running )); then
    builtin printf '\e]133;D;%s\a' "$ret"
    _rocky_si_running=0
  fi
  if [[ "$PS1" != *'133;B'* ]]; then
    PS1='\[\e]133;A\a\]'"$PS1"'\[\e]133;B\a\]'
  fi
  return $ret
}

# PS0 is expanded in the shell itself after a command is read: the array
# subscript sets _rocky_si_running without printing anything.
PS0='${_rocky_si_unused[_rocky_si_running=1]}\e]133;C\a'"${PS0-}"
if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
  PROMPT_COMMAND=(_rocky_si_prompt "${PROMPT_COMMAND[@]}")
else
  PROMPT_COMMAND="_rocky_si_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
fi
