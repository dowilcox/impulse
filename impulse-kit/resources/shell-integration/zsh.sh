# Impulse shell integration for zsh
zmodload zsh/parameter 2>/dev/null
# The terminal's secret, sent with every mark this reports, so what programs
# print can't pass for a mark or a command. A shell variable, not exported:
# programs run here don't see it.
__impulse_nonce="${__impulse_nonce:-${IMPULSE_SHELL_NONCE:-}}"
unset IMPULSE_SHELL_NONCE
__impulse_command_started=""
__impulse_names_sig=""
__impulse_path_sent=""
__impulse_urlencode() {
    # Byte by byte, so non-ASCII text is sent as its UTF-8 bytes rather than
    # as code points, in pieces, as zsh takes longer for each byte of a long
    # string. The terminal drops anything over 64 KB, so what's longer
    # encoded is cut, before a character rather than inside it.
    emulate -L zsh
    setopt no_multibyte extended_glob
    local LC_ALL=C
    local string="$1" encoded="" piece MATCH
    local -i i MBEGIN MEND
    for (( i=1; i<=${#string} && ${#encoded}<=60000; i+=512 )); do
        piece="${string[i,i+511]}"
        encoded+="${piece//(#m)[^a-zA-Z0-9._~\/-]/%${(l:2::0:)$(( [##16] #MATCH & 255 ))}}"
    done
    if (( ${#encoded} > 60000 )); then
        encoded="${encoded:0:60000}"
        case "$encoded" in
            *%) encoded="${encoded%?}" ;;
            *%?) encoded="${encoded%??}" ;;
        esac
        while [[ "$encoded" == *%[89AB]? ]]; do encoded="${encoded%???}"; done
        [[ "$encoded" == *%[C-F]? ]] && encoded="${encoded%???}"
    fi
    printf '%s' "$encoded"
}
# Commands that aren't files on PATH (aliases, functions, builtins, reserved
# words) and PATH itself, for the input bar's unknown-command underline. Sent
# again only when they change.
__impulse_report_names() {
    local sig="${#aliases}:${#functions}"
    if [[ "$sig" != "$__impulse_names_sig" ]]; then
        __impulse_names_sig="$sig"
        local names="${(k)aliases} ${(k)functions} ${(k)builtins} ${(k)reswords}"
        names="${names//[^[:graph:] ]/}"
        printf '\e]6973;Names=%s;Nonce=%s\a' "${names[1,60000]}" "$__impulse_nonce"
    fi
    if [[ "$PATH" != "$__impulse_path_sent" ]]; then
        __impulse_path_sent="$PATH"
        printf '\e]6973;Path=%s;Nonce=%s\a' "${PATH//[^[:graph:] ]/}" "$__impulse_nonce"
    fi
}
__impulse_precmd() {
    local exit_code=$?
    if [ -n "$__impulse_command_started" ]; then
        printf '\e]133;D;%d;Nonce=%s\a' "$exit_code" "$__impulse_nonce"
        __impulse_command_started=""
    fi
    printf '\e]7;file://localhost%s;Nonce=%s\a' "$(__impulse_urlencode "$PWD")" "$__impulse_nonce"
    __impulse_report_names
    printf '\e]133;A;Nonce=%s\a' "$__impulse_nonce"
}
__impulse_preexec() {
    local command="$1"
    __impulse_command_started=1
    printf '\e]6973;Command=%s;Nonce=%s\a' "$(__impulse_urlencode "$command")" "$__impulse_nonce"
    printf '\e]133;C;Nonce=%s\a' "$__impulse_nonce"
}
autoload -Uz add-zsh-hook
add-zsh-hook precmd __impulse_precmd
add-zsh-hook preexec __impulse_preexec
