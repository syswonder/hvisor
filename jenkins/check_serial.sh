#!/bin/sh
# Non-interactive virtio-console check for inner zone (/dev/pts/x).
# Usage: check_serial.sh <pts_dev> <log_file> [timeout_sec] [command...]
# Relay: check_serial.sh --relay <pts_dev> <token> [character_delay]

set -eu
export LC_ALL=C

if [ "${1:-}" = "--relay" ]; then
    pts_dev=${2:?pts device required}
    token=${3:?relay token required}
    delay=${4:-0}
    exec 3<>"$pts_dev"
    inner_settings=$(stty -g <&3)
    outer_settings=$(stty -g)
    reader=

    cleanup() {
        if [ -n "$reader" ]; then
            kill "$reader" 2>/dev/null || true
            wait "$reader" 2>/dev/null || true
        fi
        stty "$inner_settings" <&3 2>/dev/null || true
        stty "$outer_settings" 2>/dev/null || true
        printf '\n__HV_PTY_CLOSED_%s\n' "$token"
    }
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    stty raw -echo <&3
    stty -echo
    printf '\n__HV_PTY_READY_%s\n' "$token"
    cat <&3 &
    reader=$!
    while IFS= read -r line; do
        [ "$line" = "__HV_PTY_STOP_$token" ] && exit 0
        if [ "$delay" = 0 ]; then
            printf '%s\n' "$line" >&3
        else
            while [ -n "$line" ]; do
                rest=${line#?}
                printf '%s' "${line%"$rest"}" >&3
                line=$rest
                sleep "$delay"
            done
            printf '\n' >&3
        fi
    done
    exit 0
fi

pts_dev=${1:?pts device required}
log_file=${2:?log file required}
shift 2

prompt_timeout=60
if [ $# -gt 0 ] && [ "$1" -eq "$1" ] 2>/dev/null; then
    prompt_timeout=$1
    shift
fi

: > "$log_file"

read_pts() {
    timeout "${1:-2}" cat "$pts_dev" 2>/dev/null >> "$log_file" || true
}

has_console_ready() {
    tr -d '\r' < "$log_file" | sed 's/\x1b\[[0-9;?]*[ -\/]*[@-~]//g' \
        | grep -qE 'root@[^[:space:]]*[#$][[:space:]]*$|^[[:space:]]*#[[:space:]]*$|login:[[:space:]]*$'
}

deadline=$(( $(date +%s) + prompt_timeout ))
while [ "$(date +%s)" -lt "$deadline" ]; do
    printf '\r\n' > "$pts_dev" 2>/dev/null || true
    read_pts 2
    if has_console_ready; then
        break
    fi
    sleep 1
done

if ! has_console_ready; then
    echo "check_serial: timed out after ${prompt_timeout}s waiting for console prompt on $pts_dev" \
        >> "$log_file"
    exit 1
fi

if [ $# -gt 0 ]; then
    printf '%s\r\n' "$@"
    sleep 1
    read_pts 10
fi

exit 0
