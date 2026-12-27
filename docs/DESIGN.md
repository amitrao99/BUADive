# Deskhand design

Deskhand lets a language model operate a KDE/Linux desktop on the user's behalf.
The model is treated as **untrusted**: on-screen text can hijack it, so safety must
hold even when every reply is chosen by an attacker.

It works through AT-SPI2, the Linux accessibility bus. It names a control and invokes
that control's own action. It cannot synthesise key presses or pointer events, take
screenshots, read the clipboard, read files or run commands. Nothing in it depends
on Wayland or X11.

## Crates

| Crate | Job | May do I/O |
| --- | --- | --- |
| `core` | Types, policy, redaction, display sanitising, agent loop | No |
| `desktop` | AT-SPI over `zbus` blocking API; starts allowed apps | D-Bus, `/proc`, spawn |
| `planner` | Runs the `claude` CLI with all of its tools disabled | Spawns `claude` |
| `app` | CLI, configuration, terminal approvals, audit log | Terminal, own files |

`crates/core/src/types.rs` is the contract. Unsafe code is forbidden everywhere.

## Invariants

1. **Default deny.** Policy is a pure function. Anything not explicitly recognised is
   denied or needs approval. Word lists may only make a decision stricter; no word list
   ever makes something allowed.
2. **Only allowed applications are visible.** Identity is `/proc/<pid>/exe`, with the pid
   supplied by the D-Bus daemon (never by the application). Content of other
   applications is never requested, sent or logged; not even window titles.
3. **Some programs can never be allowed**, even by configuration: terminals, shells,
   interpreters, password managers, polkit agents, system settings and Deskhand itself.
4. **Secrets are never read.** Password roles have no value, cannot be written, and
   token-like or card-like strings are redacted before leaving `core`.
5. **What was approved is what runs.** The desktop re-reads owner, role, label, enabled
   and showing state immediately before acting; any difference is `Stale`. So is a
   change of value where the approval showed it, or where writing would replace it.
6. **Approval cannot be forged.** It is typed into Deskhand's own terminal, which the
   agent can neither see nor control. Pending input is discarded before each question.
   No terminal means no approval.
7. **Untrusted text cannot forge the screen.** Control characters, escape sequences,
   bidirectional overrides and invisible characters are made visible before display.
   Nothing security-relevant is elided in an approval.
8. **Nothing runs unrecorded.** The audit entry is written before the action. If writing
   fails, the task stops. Typed text is recorded only by length.
9. **Bounded.** Steps, actions per plan, elements, text sizes, D-Bus calls, model time
   and model output all have limits.
10. **No network, telemetry or self-update** in Deskhand. Only the `claude` process
    talks to the network.
11. **Fail closed.** Errors stop or deny; they never fall through to an action.

## Decisions

| Action | Decision |
| --- | --- |
| `Control` on a missing, disabled or `Secret` element, or unsupported verb | Deny |
| `Control` with `Press`, label exactly in `auto_press` | Allow |
| Any other `Control` | Confirm |
| `SetText` on a non-editable or `Secret` element, or text over the limit | Deny |
| `SetText` where `auto_text` is set | Allow |
| Any other `SetText` | Confirm, showing the full text |
| `Launch` of a configured name | Confirm; any other name is denied |
| `OpenUrl` with a plain `https` address | Confirm, showing the full address |
| `OpenUrl` otherwise (other scheme, credentials, IP or local host, control or non-ASCII characters) | Deny |
| `Wait`, `Ask`, `Done` | Allow, within limits |

A label that looks consequential (send, delete, pay, install, authorise, ...) forces
`Confirm` even if listed in `auto_press`, and removes the "allow for this session" option.
A session grant matches application, window, role, label and verb exactly, and is never
available for unlabelled controls, `SetText`, `Launch` or `OpenUrl`.

## Known limits

- Applications without accessibility support cannot be operated. Qt 5 applications
  that start after the accessibility bus do not join it under Wayland (seen with
  5.15.13 on KWin 5.27); Qt 6.4 ones do.
- If Deskhand is killed, a `claude` process it started may finish its one request.
  It has no tools and its answer goes nowhere.
- Submitting with Enter is not possible; the control must be pressed.
- Sandboxed (Flatpak/Snap) applications are not supported yet: their bus connection
  belongs to a proxy, so the executable cannot be verified.
- Another program running as the same user is outside the threat model: it can already
  read this user's files and accessibility bus.
- Redaction is best effort. Allow only applications whose content may be sent to the
  model provider.
