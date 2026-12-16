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
# for the input bar's unknown-command underline. Listing them takes a while,
# so names go again only after a command that may define some.
function __impulse_report_names
    if test -z "$__impulse_names_sent"
        set -g __impulse_names_sent 1
        set -l names (functions --all --names) (builtin --names)
        set -l joined (string join ' ' -- $names | string replace -ra '[^[:graph:] ]' '')
        printf '\e]6973;Names=%s;Nonce=%s\a' (string sub --length 60000 -- "$joined") "$__impulse_nonce"
    end
    set -l path (string join ':' -- $PATH)
    if test "$path" != "$__impulse_path_sent"
        set -g __impulse_path_sent $path
        printf '\e]6973;Path=%s;Nonce=%s\a' "$path" "$__impulse_nonce"
    end
end
function __impulse_prompt --on-event fish_prompt
    set -l exit_code $status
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
    set -l command $argv[1]
    set -g __impulse_command_started 1
    # Anywhere in the command: `curl … | source`, `x; and alias …`.
    if string match -qr '(^|[^\w.-])(function|functions|alias|source|\.|eval|funced|funcsave|fish_function_path|fish_config|fisher|omf|fundle)(\s|;|$)' -- $command
        set -g __impulse_names_sent ""
    end
    __impulse_report_command $command
    printf '\e]133;C;Nonce=%s\a' "$__impulse_nonce"
end
