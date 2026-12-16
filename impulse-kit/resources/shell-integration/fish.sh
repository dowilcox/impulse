# Impulse shell integration for fish
# The terminal's secret, sent with every mark this reports, so what programs
# print can't pass for a mark or a command. Not exported: programs run here
# don't see it.
set -q __impulse_nonce; or set -g __impulse_nonce "$IMPULSE_SHELL_NONCE"
set -e IMPULSE_SHELL_NONCE
set -g __impulse_command_started ""
set -g __impulse_names_sent ""
set -g __impulse_path_sent ""
function __impulse_urlencode
    set -l encoded (string escape --style=url -- $argv[1])
    # The terminal drops anything over 64 KB: fails instead, never cut, as
    # part of a command is another command.
    test (string length -- "$encoded") -gt 60000; and return 1
    echo -n -- $encoded
end
# Commands that aren't files on PATH (functions, builtins) and PATH itself,
# for the input bar's unknown-command underline. Sent again only on change.
# Functions come from anywhere (a plugin's event handler, a file saved in a
# functions folder), so they're listed at each prompt, which is quick.
function __impulse_report_names
    set -l names (functions --all --names)
    if test "$names" != "$__impulse_names_sent"
        set -g __impulse_names_sent "$names"
        set -l joined (string join ' ' -- $names (builtin --names) | string replace -ra '[^[:graph:] ]' '')
        printf '\e]6973;Names=%s;Nonce=%s\a' (string sub --length 60000 -- "$joined") "$__impulse_nonce"
    end
    set -l path (string join ':' -- $PATH)
    if test "$path" != "$__impulse_path_sent"
        set -g __impulse_path_sent $path
        printf '\e]6973;Path=%s;Nonce=%s\a' "$path" "$__impulse_nonce"
    end
end
# Auto-pairing plugins (fish-autopair comes with CachyOS's fish) bind brackets
# and quotes to functions that add the closing one. The input bar sends whole
# commands as typed text, which those would change: it sends this key before
# one with such a character, and the characters' bindings are put aside until
# the command runs.
function __impulse_plain_pairs
    __impulse_restore_pairs
    for mode in default insert
        for key in '(' ')' '[' ']' '{' '}' '"' "'"
            set -l binding (bind --user -M $mode $key 2>/dev/null | string match -r '^bind .*'); or continue
            set -ga __impulse_pairs $binding
            bind --user --erase -M $mode $key
        end
    end
end
function __impulse_restore_pairs
    set -q __impulse_pairs; or return 0
    for binding in $__impulse_pairs
        eval $binding
    end
    set -e __impulse_pairs
end
# Ctrl+Alt+Shift+F12, which fish ignores where it isn't bound. fish before 4
# knows no such names, only what the terminal sends.
function __impulse_bind_plain_pairs
    for mode in default insert
        if string match -qr '^[0-3]\.' -- $version
            bind --user -M $mode \e\[24\;8~ __impulse_plain_pairs
        else
            bind --user -M $mode ctrl-alt-shift-f12 __impulse_plain_pairs
        end
    end
end
__impulse_bind_plain_pairs
functions --erase __impulse_bind_plain_pairs
function __impulse_prompt --on-event fish_prompt
    set -l exit_code $status
    __impulse_restore_pairs
    if test -n "$__impulse_command_started"
        printf '\e]133;D;%d;Nonce=%s\a' $exit_code "$__impulse_nonce"
        set -g __impulse_command_started ""
    end
    printf '\e]7;file://localhost%s;Nonce=%s\a' (__impulse_urlencode $PWD) "$__impulse_nonce"
    __impulse_report_names
    printf '\e]133;A;Nonce=%s\a' "$__impulse_nonce"
end
# The command about to run; nothing for one too long to send.
function __impulse_report_command
    set -l encoded (__impulse_urlencode $argv[1]); or return 0
    printf '\e]6973;Command=%s;Nonce=%s\a' "$encoded" $__impulse_nonce
end
function __impulse_preexec --on-event fish_preexec
    set -g __impulse_command_started 1
    __impulse_restore_pairs
    __impulse_report_command $argv[1]
    printf '\e]133;C;Nonce=%s\a' "$__impulse_nonce"
end
