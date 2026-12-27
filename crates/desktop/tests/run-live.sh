#!/usr/bin/env bash
# Runs the live desktop tests on a private session bus and a private display, so
# that nothing on the real desktop is read or operated.
#
#   run-live.sh [FILTER...]   all tests under Xvfb (X11)
#   run-live.sh --wayland     the tests under kwin_wayland --virtual
#
# Needs: dbus-run-session, at-spi2-core, Xvfb, kcalc, kwrite, GTK 3 and PyGObject
# for /usr/bin/python3.12; for --wayland also kwin_wayland and qtwayland5.
#
# Only processes started here are stopped: by recorded pid, and after each session
# any helper that D-Bus started for it, recognised by the session's private
# XDG_RUNTIME_DIR in its environment.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
cargo_test=(cargo test --manifest-path "$root/Cargo.toml" -p deskhand-desktop --test live)

if [[ ${1:-} != --inside ]]; then
    mode=x11
    if [[ ${1:-} == --wayland ]]; then mode=wayland; shift; fi
    scratch=$(mktemp -d "${TMPDIR:-/tmp}/deskhand-live.XXXXXX")
    mkdir "$scratch/home" "$scratch/tmp"
    runtime=

    stop_strays() {
        [[ -n $runtime ]] || return 0
        local env pid
        for env in /proc/[0-9]*/environ; do
            pid=${env#/proc/}
            pid=${pid%/environ}
            if { tr '\0' '\n' <"$env"; } 2>/dev/null | grep -qx "XDG_RUNTIME_DIR=$runtime"; then
                kill "$pid" 2>/dev/null || true
            fi
        done
    }
    trap 'stop_strays; rm -rf "$scratch" 2>/dev/null || true' EXIT

    # Built before HOME changes, so that the toolchain is found.
    "${cargo_test[@]}" --no-run

    cargo_home=${CARGO_HOME:-$HOME/.cargo}
    rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
    sessions=0
    session() {
        sessions=$((sessions + 1))
        runtime=$scratch/run.$sessions
        mkdir -m 700 "$runtime"
        local status=0
        env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u NO_AT_BRIDGE \
            -u AT_SPI_BUS_ADDRESS \
            CARGO_HOME="$cargo_home" RUSTUP_HOME="$rustup_home" \
            HOME="$scratch/home" XDG_RUNTIME_DIR="$runtime" TMPDIR="$scratch/tmp" \
            timeout 300 dbus-run-session -- \
            bash "$here/run-live.sh" --inside "$mode" "$scratch" "$@" || status=$?
        stop_strays
        return "$status"
    }

    if [[ $mode == x11 || $# -gt 0 ]]; then
        session "$@"
    else
        # Qt 5.15 applications started while the accessibility bus is already up
        # never join it under Wayland. So each KDE test gets a session of its own,
        # in which the application is up before anything asks for the bus.
        failed=0
        session --skip kde_ || failed=1
        for test in kde_kcalc kde_kwrite_editor kde_kwrite_dialog; do
            session "$test" || failed=1
        done
        echo "NOT RUN under Wayland: kde_launched_application_is_found_and_reaped" \
            "(a program launched now would start after the bus)"
        exit "$failed"
    fi
    exit
fi

mode=$2
scratch=$3
shift 3
pids=()
cleanup() {
    for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
    wait 2>/dev/null || true
}
trap cleanup EXIT

export QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 QT_ACCESSIBILITY=1
if [[ $mode == wayland ]]; then
    # The installed binary has a file capability that containers refuse; a copy
    # does not carry it.
    cp /usr/bin/kwin_wayland "$scratch/kwin_wayland"
    "$scratch/kwin_wayland" --virtual --no-lockscreen --socket deskhand-wayland \
        >"$scratch/kwin.log" 2>&1 &
    pids+=($!)
    for _ in $(seq 100); do
        [[ -S $XDG_RUNTIME_DIR/deskhand-wayland ]] && break
        sleep 0.1
    done
    [[ -S $XDG_RUNTIME_DIR/deskhand-wayland ]] || { cat "$scratch/kwin.log"; exit 1; }
    export WAYLAND_DISPLAY=deskhand-wayland XDG_SESSION_TYPE=wayland
    export QT_QPA_PLATFORM=wayland GDK_BACKEND=wayland
    display_variable=WAYLAND_DISPLAY
else
    # -noreset: otherwise the server forgets the root window properties, among them
    # the accessibility bus address, whenever its last client leaves.
    rm -f "$scratch/display"
    Xvfb -noreset -displayfd 3 -screen 0 1280x1000x24 \
        3>"$scratch/display" >"$scratch/xvfb.log" 2>&1 &
    pids+=($!)
    for _ in $(seq 100); do
        [[ -s $scratch/display ]] && break
        sleep 0.1
    done
    [[ -s $scratch/display ]] || { cat "$scratch/xvfb.log"; exit 1; }
    DISPLAY=:$(cat "$scratch/display")
    export DISPLAY XDG_SESSION_TYPE=x11 QT_QPA_PLATFORM=xcb GDK_BACKEND=x11
    display_variable=DISPLAY
fi
# As a desktop login does, so that the accessibility services see the display.
dbus-update-activation-environment "$display_variable" XDG_SESSION_TYPE

export DESKHAND_LIVE=$mode
"${cargo_test[@]}" -- --ignored --test-threads=1 "$@" 2>&1
