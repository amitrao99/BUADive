# Deskhand

Deskhand lets Claude operate applications on your KDE/Linux desktop, asking you
before it acts.

**It is new and has not been independently audited.** It can press buttons in your
applications. Start with something harmless, and read what it asks you.

## How it differs from screenshot-and-mouse agents

It works through the accessibility bus (AT-SPI), not through pixels. It names a
control and invokes that control's own action. It takes no screenshots, sends no
key presses or mouse movements, and reads no files or clipboard. It sees only the
applications you list. It works on X11 and Wayland, with
one exception under [known limits](#known-limits).

The price: it can do less. An application without accessibility support cannot be
operated, and there is no Enter key.

## Requirements

- Linux with KDE Plasma, and the AT-SPI accessibility bus (`at-spi2-core`)
- [Claude Code](https://claude.com/claude-code), signed in with a Claude
  subscription (run `claude`, then `/login`)
- `xdg-open` (from `xdg-utils`), for opening web addresses
- Rust 1.89 or newer, to build

## Build and set up

```sh
cargo build --release --locked
install -Dm755 target/release/deskhand ~/.local/bin/deskhand

deskhand setup     # turns accessibility on and writes a starter config
deskhand doctor    # checks everything; makes no model call
```

Close and reopen applications that were already running, or they will not show up.
Deskhand refuses to run as root.

## Configuration

`~/.config/deskhand/config.toml` (or under `$XDG_CONFIG_HOME`). It must belong to
you and not be writable by anyone else. Nothing is allowed by default.

```toml
[claude]
# program = "/usr/local/bin/claude"  # absolute path; searched for on PATH if unset
# model = "sonnet"                   # the claude CLI's default if unset
effort = "low"                       # low, medium, high, xhigh or max
timeout_secs = 90                    # 10 to 600, per model call
allow_billed_login = false           # see "Sign-in" below

[limits]
max_steps = 40                       # 1 to 100

[[app]]
name = "kcalc"                       # a-z, 0-9, _ and -
exe = "/usr/bin/kcalc"               # the program itself, not a script
auto_press = ["1", "2", "3"]         # exact labels pressed without asking
# args = []                          # fixed arguments used to start it
# auto_text = false                  # true: enter text without asking
```

`deskhand apps` lists what is running, with a snippet to copy for each program that
may be added. Some can never be added, because operating them could run commands,
read secrets or change the system: terminals, shells, interpreters, editors and
file managers that can run commands, password managers, system settings, Deskhand
itself and others.

`auto_press` and `auto_text` trust what an application calls its controls. A web
page can call a button anything, so do not use them for a browser or for anything
else that shows other people's content.

## Use

```sh
deskhand run "work out 17 times 23 in the calculator"
deskhand                 # prompt: one goal at a time; `quit` or Ctrl+D leaves
deskhand apps
deskhand log 50          # the last 50 audit entries
```

Before an action runs, Deskhand shows exactly what it will do:

```
[y] once  [s] this session  [n] no  [q] stop:
```

`s` allows that same control for the rest of the task, and is not always offered.
An empty line means no. Ctrl+C stops the task. Approvals are read only from the
terminal Deskhand runs in; without one, a task stops at the first action that needs
approval.

Exit codes: 0 done, 1 failed or step limit, 2 usage or config error, 130 stopped.

## Sign-in

Deskhand uses your Claude Code login and never handles the credentials. It does not
pass `ANTHROPIC_*` environment variables to the CLI, so an API key set there is not
used. If the CLI says it is signed in some other way than with a subscription, each
step may be billed per use: Deskhand says so and asks before it starts. Set
`allow_billed_login = true` to accept that without being asked.

## What is sent to Anthropic

Through the `claude` CLI, on your account, at each step:

- your goal, and the names of the allowed applications;
- the controls of **allowed applications** that are on screen: their labels,
  their text and values, window titles and states;
- what was done so far, including your answers to the model's questions.

Password fields are never read. Strings that look like tokens or card numbers are
removed first, **on a best-effort basis**. Do not allow an application that shows
things you would not send. Deskhand itself makes no network connections and has no
telemetry or self-update.

## Safety model

The model is treated as untrusted, because text on screen can hijack it. It can
only choose from a fixed set of actions. A policy that denies by default decides
each one, anything not explicitly allowed needs your approval, the control is
checked again just before it is used, and each action is written to the audit log
before it runs. The full list of invariants is in [docs/DESIGN.md](docs/DESIGN.md).

The audit log is `~/.local/state/deskhand/audit.jsonl` (or under
`$XDG_STATE_HOME`), readable only by you. It holds your goals and descriptions of
actions; typed text and your answers are recorded only by length.

## Known limits

- Only applications with accessibility support can be operated.
- Under Wayland, Qt 5 applications (Plasma 5 and older programs) usually stay
  invisible if they start after the accessibility service. Qt 6 applications
  (Plasma 6) and GTK ones are fine. Starting the Qt 5 application
  yourself with `QT_QPA_PLATFORM=xcb` may help; that is untested.
- Text can only be entered where the application allows it. Ordinary fields work;
  KWrite's main editor can be read but not written.
- No Enter key: to submit something, a button has to be pressed.
- Flatpak and Snap applications are not supported.
- Interpreters are forbidden, so applications written in Python and the like
  cannot be allowed. A launcher script cannot be listed either; list the program
  it starts.
- Applications choose their own labels. A misleading label can mislead you too.
- Other programs running as your user are outside the threat model. They can
  already read your files, and the accessibility bus once it is on.
- One task runs at a time.

## Uninstall

```sh
rm ~/.local/bin/deskhand
rm -r ~/.config/deskhand ~/.local/state/deskhand
```

Accessibility may stay on after `deskhand setup`. If nothing else of yours needs
it, turn it off with:

```sh
dbus-send --session --dest=org.a11y.Bus /org/a11y/bus \
  org.freedesktop.DBus.Properties.Set \
  string:org.a11y.Status string:IsEnabled variant:boolean:false
```

## Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked      # needs python3
```

The `allow-root-for-tests` feature of the `deskhand` package lets the binary run as
root, for tests in throwaway containers. Never build a binary you use with it.
