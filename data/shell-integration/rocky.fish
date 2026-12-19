# Rocky shell integration for fish 3.x: semantic prompt marks (OSC 133).
# fish 4 and newer emit these marks themselves; nothing is needed there.
#
# Add to ~/.config/fish/config.fish (fish 3.x only):
#   test "$TERM_PROGRAM" = rocky; and rocky shell-integration fish | source
status is-interactive; or exit 0
set -q __rocky_si_loaded; and exit 0
test (string split -f1 . $version) -ge 4; and exit 0
set -g __rocky_si_loaded 1

function __rocky_si_prompt --on-event fish_prompt
    if set -q __rocky_si_status
        printf '\e]133;D;%s\a' $__rocky_si_status
        set -e __rocky_si_status
    end
    printf '\e]133;A\a'
    if not functions -q __rocky_si_original_prompt; and functions -q fish_prompt
        functions -c fish_prompt __rocky_si_original_prompt
        function fish_prompt
            __rocky_si_original_prompt
            printf '\e]133;B\a'
        end
    end
end

function __rocky_si_preexec --on-event fish_preexec
    printf '\e]133;C;cmdline=%s\a' (string replace -ra '[[:cntrl:]]' ' ' -- $argv[1] | string sub -l 300)
end

function __rocky_si_postexec --on-event fish_postexec
    set -g __rocky_si_status $status
end
