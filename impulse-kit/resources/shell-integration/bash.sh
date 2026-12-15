# Impulse shell integration for bash
# The terminal's secret, sent with every mark this reports, so what programs
# print can't pass for a mark or a command. A shell variable, not exported:
# programs run here don't see it.
__impulse_nonce="${__impulse_nonce:-${IMPULSE_SHELL_NONCE:-}}"
unset IMPULSE_SHELL_NONCE
__impulse_command_started=""
# Set while PROMPT_COMMAND runs: the DEBUG trap fires for its entries
# (history -a, direnv, starship…) too, and those aren't commands.
__impulse_in_prompt=""
__impulse_names_sent=""
__impulse_path_sent=""
# The newest history entry when the prompt was drawn: a different one at
# preexec is the line just typed.
__impulse_history_mark=""
__impulse_urlencode() {
    # Byte by byte in the C locale, so non-ASCII text is sent as its UTF-8
    # bytes (bash 3.2 reports bytes above 0x7F as negative numbers), in
    # pieces, as bash takes longer for each byte of a long string: in each,
    # every kind of byte to escape at once, % first. The terminal drops
    # anything over 64 KB, so what's longer encoded is cut, before a
    # character rather than inside it.
    local LC_ALL=C
    local string="$1" encoded="" piece rest i c v
    for (( i=0; i<${#string} && ${#encoded}<=60000; i+=256 )); do
        piece="${string:$i:256}"
        piece="${piece//%/%25}"
        rest="$piece"
        while true; do
            # On to the next byte to escape.
            rest="${rest#"${rest%%[!a-zA-Z0-9._~/%-]*}"}"
            [ -n "$rest" ] || break
            c="${rest:0:1}"
            rest="${rest//"$c"/}"
            printf -v v '%d' "'$c"
            (( v < 0 )) && (( v += 256 ))
            printf -v v '%%%02X' "$v"
            piece="${piece//"$c"/$v}"
        done
        encoded+="$piece"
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
# Commands that aren't files on PATH (aliases, functions, builtins, keywords)
# and PATH itself, for the input bar's unknown-command underline. Names go
# again after a command that may define some.
__impulse_report_names() {
    if [ -z "$__impulse_names_sent" ]; then
        __impulse_names_sent=1
        local names
        names=$(compgen -a -A function -b -k 2>/dev/null)
        names="${names//[^[:graph:]]/ }"
        printf '\e]6973;Names=%s;Nonce=%s\a' "${names:0:60000}" "$__impulse_nonce"
    fi
    if [ "$PATH" != "$__impulse_path_sent" ]; then
        __impulse_path_sent="$PATH"
        printf '\e]6973;Path=%s;Nonce=%s\a' "${PATH//[^[:graph:] ]/}" "$__impulse_nonce"
    fi
}
# Keep the end marker last, after anything added to PROMPT_COMMAND since.
# From bash 5.1 PROMPT_COMMAND may be an array whose elements all run in
# turn (systemd's profile.d script appends its own), so the marker is then
# the array's last element: at the end of element 0 it would run before the
# others, and the DEBUG trap would take them for the command typed.
__impulse_order_prompt_command() {
    if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )) \
        && (( ${#PROMPT_COMMAND[@]} > 1 )); then
        [[ "${PROMPT_COMMAND[${#PROMPT_COMMAND[@]}-1]}" == __impulse_prompt_end ]] && return
        local entries=() entry
        for entry in "${PROMPT_COMMAND[@]}"; do
            entry="${entry//;__impulse_prompt_end/}"
            [[ "$entry" == __impulse_prompt_end ]] || entries+=("$entry")
        done
        PROMPT_COMMAND=("${entries[@]}" __impulse_prompt_end)
    else
        case "$PROMPT_COMMAND" in
            *__impulse_prompt_end) ;;
            *) PROMPT_COMMAND="${PROMPT_COMMAND//;__impulse_prompt_end/};__impulse_prompt_end" ;;
        esac
    fi
}
__impulse_prompt_command() {
    local exit_code=$?
    __impulse_in_prompt=1
    __impulse_order_prompt_command
    if [ -n "$__impulse_command_started" ]; then
        printf '\e]133;D;%d;Nonce=%s\a' "$exit_code" "$__impulse_nonce"
        __impulse_command_started=""
    fi
    printf '\e]7;file://localhost%s;Nonce=%s\a' "$(__impulse_urlencode "$PWD")" "$__impulse_nonce"
    __impulse_report_names
    __impulse_history_mark=$(HISTTIMEFORMAT= builtin history 1 2>/dev/null)
    printf '\e]133;A;Nonce=%s\a' "$__impulse_nonce"
}
__impulse_prompt_end() {
    __impulse_in_prompt=""
}
__impulse_preexec() {
    local command="$1"
    [ -n "$__impulse_in_prompt" ] && return
    case "$command" in
        __impulse_prompt_command*|__impulse_prompt_end*|__impulse_preexec*) return ;;
    esac
    if [ -n "$__impulse_command_started" ]; then
        return
    fi
    __impulse_command_started=1
    # $BASH_COMMAND is the first simple command with aliases expanded; the
    # line as typed is the newest history entry when one was added. When
    # none was (a repeat left out by ignoredups, a line by ignorespace or
    # HISTIGNORE), the newest entry is still the line if, with its alias
    # expanded, it starts with $BASH_COMMAND.
    local entry typed first value expanded
    entry=$(HISTTIMEFORMAT= builtin history 1 2>/dev/null)
    if [ -n "$entry" ] && [[ $entry =~ ^[[:space:]]*[0-9]+\*?[[:space:]]+(.*)$ ]]; then
        typed="${BASH_REMATCH[1]}"
        if [ "$entry" != "$__impulse_history_mark" ]; then
            command="$typed"
        else
            first="${typed%%[[:space:]]*}"
            expanded="$typed"
            if value=$(builtin alias -- "$first" 2>/dev/null); then
                eval "value=${value#alias "$first"=}"
                expanded="$value${typed#"$first"}"
            fi
            [[ "$expanded" == "$command"* ]] && command="$typed"
        fi
    fi
    case "$command" in
        alias*|unalias*|source*|". "*|function*|*"()"*|unset*|eval*) __impulse_names_sent="" ;;
    esac
    printf '\e]6973;Command=%s;Nonce=%s\a' "$(__impulse_urlencode "$command")" "$__impulse_nonce"
    printf '\e]133;C;Nonce=%s\a' "$__impulse_nonce"
}
if [[ ! "$PROMPT_COMMAND" == *"__impulse_prompt_command"* ]]; then
    PROMPT_COMMAND="__impulse_prompt_command${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
    __impulse_order_prompt_command
fi
__impulse_orig_debug_trap=$(trap -p DEBUG | sed "s/trap -- '\\(.*\\)' DEBUG/\\1/")
trap '__impulse_preexec "$BASH_COMMAND"; eval "$__impulse_orig_debug_trap"' DEBUG
