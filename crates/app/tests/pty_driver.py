"""Types at a real pseudo-terminal while `pty_tests::child` asks its questions.

Usage: python3 pty_driver.py TEST_BINARY
"""
import os
import pty
import select
import signal
import sys
import time

exe = sys.argv[1]
pid, master = pty.fork()
if pid == 0:
    os.environ["DESKHAND_PTY_CHILD"] = "1"
    os.execv(exe, [exe, "--exact", "pty_tests::child", "--ignored", "--nocapture"])

seen = b""
transcript = b""


def fail(why):
    os.kill(pid, signal.SIGKILL)
    sys.exit(f"{why}\n--- terminal ---\n{transcript.decode(errors='replace')}")


def pump(wait):
    """Collects output; returns False at end of file."""
    global seen, transcript
    if select.select([master], [], [], wait)[0]:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            return False
        if not chunk:
            return False
        seen += chunk
        transcript += chunk
    return True


def expect(marker):
    global seen
    deadline = time.monotonic() + 20
    while marker not in seen:
        if not pump(0.05) or time.monotonic() > deadline:
            fail(f"never saw {marker!r}")
    seen = seen.split(marker, 1)[1]


def send(data):
    while data:
        data = data[os.write(master, data[:256]):]
        pump(0)  # drain the echo so the terminal never fills up


PROMPT = b"[q] stop: "

# 1. Typed before the question existed: must not count.
expect(b"TYPE AHEAD NOW")
send(b"y\n")
expect(PROMPT)
send(b"n\n")
expect(b"RESULT typeahead Deny")

# 2. A line longer than the terminal keeps is invalid, not truncated to "y".
expect(PROMPT)
send(b"y" * 6000 + b"\n")
expect(b"not one of the choices")
expect(PROMPT)
send(b"y\n")
expect(b"RESULT long Once")

# 3. A question.
expect(b"decline): ")
send(b"blue sky\n")
expect(b'RESULT ask Some("blue sky")')

# 4. Ctrl+D.
expect(PROMPT)
send(b"\x04")
expect(b"RESULT eof Stop")

# 5. Ctrl+C while the read is waiting.
expect(PROMPT)
time.sleep(0.3)
send(b"\x03")
expect(b"RESULT interrupt Stop stop=true")

while pump(1):
    pass
status = os.waitpid(pid, 0)[1]
if status != 0:
    fail(f"the child exited with status {status}")
