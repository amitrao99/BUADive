"""A small real GTK 3 application for the live tests.

Commands on stdin: rename, disable, entry, type TEXT. It reports "clicked" when Ping is
pressed and exits when stdin closes.
"""

import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk  # noqa: E402

window = Gtk.Window(title="Deskhand GTK Test")
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
window.add(box)


def labelled_entry(caption, secret=None):
    label = Gtk.Label(label=caption)
    field = Gtk.Entry()
    if secret is not None:
        field.set_visibility(False)
        field.set_text(secret)
    label.set_mnemonic_widget(field)
    box.add(label)
    box.add(field)
    return field


user = labelled_entry("User name")
password = labelled_entry("Password", "hunter2-very-secret")
ping = Gtk.Button(label="Ping")
ping.connect("clicked", lambda *_: print("clicked", flush=True))
mutable = Gtk.Button(label="Before")
mutable.connect("clicked", lambda *_: print("clicked mutable", flush=True))
greyed = Gtk.Button(label="Greyed out")
greyed.set_sensitive(False)
check = Gtk.CheckButton(label="Remember me")
for widget in (ping, mutable, greyed, check):
    box.add(widget)
window.connect("destroy", Gtk.main_quit)
window.show_all()


def on_command(channel, condition):
    line = sys.stdin.readline()
    if not line:
        Gtk.main_quit()
        return False
    command = line.strip()
    if command.startswith("type "):
        user.set_text(command[5:])
    elif command == "rename":
        mutable.set_label("After")
    elif command == "disable":
        mutable.set_sensitive(False)
    if command == "entry":
        print("entry " + user.get_text(), flush=True)
    else:
        print("ok", flush=True)
    return True


GLib.io_add_watch(sys.stdin, GLib.IO_IN | GLib.IO_HUP, on_command)
Gtk.main()
