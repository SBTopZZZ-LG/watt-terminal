# Watt shell integration. Sourced by the shim .zshrc after the user's config, or evaluated from an injected blob
# (core/inject.rs). It has no top-level return, so eval is safe.
# Every OSC 133/633 event carries n=<nonce>; the Rust scanner (core/scanner.rs) ignores any event without it.
# Event order per prompt: E, C (command) / D (exit), Cwd and OSC 7 (cwd), then titles, then A and B (prompt).

# E payload escaping: backslash, ';' and every C0 byte (including ESC and BEL) become \\ or \xHH,
# so the payload has no raw ';' or terminator bytes.
_watt_escape_e() {
  local s=$1 out='' c
  local -i i
  for (( i = 1; i <= ${#s}; i++ )); do
    c=${s[i]}
    case $c in
      \\) out+="\\\\" ;;
      \;) out+='\x3b' ;;
      [[:cntrl:]]) printf -v c '\\x%02x' "'${s[i]}"; out+=$c ;;
      *) out+=$c ;;
    esac
  done
  REPLY=$out
}

# Percent-encode a path for OSC 7 (byte-wise, C locale).
_watt_urlencode() {
  local LC_ALL=C s=$1 c out='' i
  for (( i = 1; i <= ${#s}; i++ )); do
    c=${s[i]}
    case $c in
      [a-zA-Z0-9/._~-]) out+=$c ;;
      *) printf -v c '%%%02X' "'$c"; out+=$c ;;
    esac
  done
  REPLY=$out
}

# Agent-history marker: Rust arms <agent_dir>/.watt-agent-<nonce> (content "<nonce>\n<command>") before writing a
# Source::Agent line, only on a local level. Consumed exactly once, by whichever hook runs first; a stale marker
# must never suppress a later user line, so every path that reads it truncates it.
_watt_clear_marker() {
  if [[ -n ${_watt_agent_file-} && -e "$_watt_agent_file" ]]; then : > "$_watt_agent_file" 2>/dev/null; fi
  return 0
}

# zshaddhistory hook: return 1 (do not record) only when the line is exactly the armed agent command. The raw
# line always carries a trailing newline, so all trailing newlines (never spaces) are stripped from both sides.
_watt_add_history() {
  local line=$1 content nonce cmd hist
  if [[ -z ${_watt_agent_file-} || ! -r "$_watt_agent_file" ]]; then return 0; fi
  content=$(<"$_watt_agent_file")
  : > "$_watt_agent_file" 2>/dev/null
  nonce=${content%%$'\n'*}
  if [[ $content == *$'\n'* ]]; then cmd=${content#*$'\n'}; else cmd=''; fi
  hist=$line
  while [[ $hist == *$'\n' ]]; do hist=${hist%$'\n'}; done
  while [[ $cmd == *$'\n' ]]; do cmd=${cmd%$'\n'}; done
  if [[ $nonce == "$_WATT_NONCE" && $cmd == "$hist" ]]; then return 1; fi
  return 0
}

_watt_precmd() {
  local ret=$? pst=("${pipestatus[@]}")
  local -a fixed=()
  local had_run=$_watt_ran
  _watt_clear_marker
  if [[ ${zshaddhistory_functions[1]} != _watt_add_history ]]; then
    zshaddhistory_functions=(_watt_add_history ${zshaddhistory_functions:#_watt_add_history})
  fi
  if (( _watt_ran )); then
    _watt_ran=0
    printf '\033]133;D;n=%s;exit=%d;ps=%s\033\\' "$_WATT_NONCE" "$ret" "${(j:,:)pst}"
  fi
  if [[ ${precmd_functions[1]} != _watt_precmd ]]; then
    precmd_functions=(_watt_precmd ${precmd_functions:#_watt_precmd})
    fixed+=precmd-order
  fi
  # The gap is added back below only when a command ran, so drop the previous one first.
  PROMPT=${PROMPT/"$_watt_pA$_watt_gap"/"$_watt_pA"}
  if [[ $PROMPT != *"$_watt_pA"* || $PROMPT != *"$_watt_pB"* ]]; then
    PROMPT=${PROMPT//"$_watt_pA"/}
    PROMPT=${PROMPT//"$_watt_pB"/}
    PROMPT=$_watt_pA$PROMPT$_watt_pB
    fixed+=ps1
  fi
  if (( had_run )) && [[ $_watt_gap_on != 0 ]]; then
    PROMPT=${PROMPT/"$_watt_pA"/"$_watt_pA$_watt_gap"}
  fi
  if [[ $PS2 != *"$_watt_pP"* ]]; then
    PS2=${PS2//"$_watt_pP"/}
    PS2=$_watt_pP$PS2
    fixed+=ps2
  fi
  if (( ${#fixed} )); then
    printf '\033]633;Degraded;n=%s;reason=%s\033\\' "$_WATT_NONCE" "${(j:+:)fixed}"
  fi
  _watt_urlencode "$PWD"
  printf '\033]7;file://%s%s\033\\' "${HOST:-localhost}" "$REPLY"
  _watt_escape_e "$PWD"
  printf '\033]633;Cwd;n=%s;%s\033\\' "$_WATT_NONCE" "$REPLY"
  return $ret
}

_watt_preexec() {
  _watt_clear_marker
  _watt_ran=1
  _watt_escape_e "$1"
  printf '\033]633;E;n=%s;%s\033\\' "$_WATT_NONCE" "$REPLY"
  printf '\033]133;C;n=%s\033\\' "$_WATT_NONCE"
}

# Hello: the observer treats a shell that has said Hello as observable. The shim prints it last (.zshrc); an injected
# shell prints it from the install branch at the bottom of this file. Values lose ';' and control bytes.
_watt_hello() {
  local user=${USER-} host=${HOST-} ver=${ZSH_VERSION-}
  user=${user//[[:cntrl:];]/}
  host=${host//[[:cntrl:];]/}
  ver=${ver//[[:cntrl:];]/}
  printf '\033]633;Hello;n=%s;v=1;sh=zsh;ver=%s;user=%s;host=%s;pid=%d\033\\' "$_WATT_NONCE" "$ver" "$user" "$host" $$
}

# Installs the hooks for the nonce in $1. Called once per shell.
_watt_start() {
  typeset -g _WATT_NONCE=$1
  typeset -g _watt_ran=0
  typeset -g _watt_pA _watt_pB _watt_pP
  printf -v _watt_pA '%%{\033]133;A;n=%s\033\\%%}' "$_WATT_NONCE"
  printf -v _watt_pB '%%{\033]133;B;n=%s\033\\%%}' "$_WATT_NONCE"
  printf -v _watt_pP '%%{\033]133;P;n=%s;k=s\033\\%%}' "$_WATT_NONCE"

  # A blank row before each prompt that follows a command. It is a literal newline right after pA, so A is emitted on
  # the settled cursor row and that row stays blank. The separator line sits in it. WATT_PROMPT_GAP=0 turns it off.
  # The old AGENT_TERM_PROMPT_GAP is read when WATT_PROMPT_GAP is unset or empty (core/env.rs has the same rule).
  typeset -g _watt_gap=$'\n'
  typeset -g _watt_gap_on=${WATT_PROMPT_GAP:-${AGENT_TERM_PROMPT_GAP:-1}}

  # Agent-history suppression: the marker file for this level. An injected shell gets the shim dir from the blob
  # (_watt_inject_agent_dir); the top-level shell gets it from the shim .zshrc's _watt_shim (still set here).
  if [[ -n ${_watt_inject_nonce-} ]]; then
    typeset -g _watt_agent_dir=${_watt_inject_agent_dir-}
  else
    typeset -g _watt_agent_dir=${_watt_shim-}
  fi
  if [[ -n $_watt_agent_dir ]]; then
    typeset -g _watt_agent_file="$_watt_agent_dir/.watt-agent-$_WATT_NONCE"
  else
    typeset -g _watt_agent_file=
  fi
  zshaddhistory_functions=(_watt_add_history ${zshaddhistory_functions:#_watt_add_history})
  precmd_functions=(_watt_precmd ${precmd_functions:#_watt_precmd})
  preexec_functions+=(_watt_preexec)
  PROMPT=$_watt_pA$PROMPT$_watt_pB
  PS2=$_watt_pP$PS2
}

# Already installed: say so and leave the nonce and the hooks alone. Otherwise the nonce comes from the injected blob
# (plain variable, never exported) or from the environment, as the shim has always done.
if (( ${precmd_functions[(Ie)_watt_precmd]} )); then
  print -r -- 'watt: already integrated'
elif [[ -n ${_watt_inject_nonce-} ]]; then
  _watt_start "$_watt_inject_nonce"
  _watt_hello
elif [[ -n ${WATT_NONCE-} ]]; then
  _watt_start "$WATT_NONCE"
  unset WATT_NONCE
fi
