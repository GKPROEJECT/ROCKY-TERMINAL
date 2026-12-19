# Rocky shell integration for zsh: semantic prompt marks (OSC 133).
#
# Rocky loads this automatically for zsh (behavior.shell_integration). To
# load it by hand, for example inside ssh sessions, add to ~/.zshrc:
#   [[ "$TERM_PROGRAM" == rocky ]] && source <(rocky shell-integration zsh)
[[ -o interactive ]] || return 0
(( ${+_rocky_si_loaded} )) && return 0
typeset -g _rocky_si_loaded=1 _rocky_si_running=0
typeset -g _rocky_si_end=$'%{\e]133;B\a%}'

_rocky_si_precmd() {
  local ret=$?
  if (( _rocky_si_running )); then
    builtin printf '\e]133;D;%s\a' "$ret"
    _rocky_si_running=0
  fi
  # Stay the last precmd hook, so prompt themes that rebuild PS1 run first.
  if [[ ${precmd_functions[-1]} != _rocky_si_precmd ]]; then
    precmd_functions=(${precmd_functions:#_rocky_si_precmd} _rocky_si_precmd)
  fi
  # The command line starts where the prompt ends (after RPROMPT if any).
  [[ $PS1 == *$_rocky_si_end ]] || PS1="${PS1//$_rocky_si_end/}$_rocky_si_end"
  if [[ -n $RPS1 && $RPS1 != *$_rocky_si_end ]]; then
    RPS1="${RPS1//$_rocky_si_end/}$_rocky_si_end"
  fi
  builtin printf '\e]133;A\a'
  return $ret
}

_rocky_si_preexec() {
  _rocky_si_running=1
  builtin printf '\e]133;C;cmdline=%s\a' "${${1//[[:cntrl:]]/ }[1,300]}"
}

autoload -Uz add-zsh-hook
add-zsh-hook precmd _rocky_si_precmd
add-zsh-hook preexec _rocky_si_preexec
