"""A hand-written accessible application for the live tests.

It speaks AT-SPI directly on the accessibility bus, so it can misbehave in ways a
real toolkit will not, and it records every method call that reaches it.

    fake_app.py SCENARIO LOG [--unregistered] [OTHER_BUS_NAME]

On stdout: "ready <own name> <registry name>", then one "ok" per stdin command.
It exits when stdin closes.
"""

import sys
import time

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

ROOT = "/org/a11y/atspi/accessible/root"

APPLICATION, FRAME, CHECK_BOX, LABEL, PASSWORD_TEXT, PUSH_BUTTON = 75, 23, 7, 29, 40, 43
FILLER, PANEL, ENTRY, TERMINAL, COMBO_BOX = 20, 39, 79, 60, 11

CHECKED, EDITABLE, ENABLED, SENSITIVE, SHOWING, VISIBLE = 4, 7, 8, 24, 25, 30
LABELLED_BY = 2

ACCESSIBLE = "org.a11y.atspi.Accessible"
ACTION = "org.a11y.atspi.Action"
TEXT = "org.a11y.atspi.Text"
EDITABLE_TEXT = "org.a11y.atspi.EditableText"

scenario, log_path = sys.argv[1], sys.argv[2]
rest = sys.argv[3:]
registered = "--unregistered" not in rest
other = next((a for a in rest if a.startswith(":")), None)

connection = None
own = ""
log = open(log_path, "a", buffering=1)


def node(role, name="", children=(), **extra):
    made = {
        "role": role,
        "name": name,
        "description": "",
        "states": {ENABLED, SENSITIVE, SHOWING, VISIBLE},
        "children": list(children),
        "actions": [],
        "attributes": {},
        "relations": [],
        "text": None,
    }
    made.update(extra)
    return made


def button(name, **extra):
    return node(PUSH_BUTTON, name, actions=["SetFocus", "Press"], **extra)


def entry(name, text, role=ENTRY, **extra):
    made = node(role, name, text=text, editable=True, **extra)
    made["states"] = made["states"] | {EDITABLE}
    return made


# path -> node. Paths that are generated on demand are handled by `lookup`.
nodes = {}


def tree(frame_title, contents):
    """contents: list of (path, node) or (bus, path) references under one window."""
    children = []
    for item in contents:
        if isinstance(item[1], dict):
            nodes[item[0]] = item[1]
            children.append((None, item[0]))
        else:
            children.append(item)
    nodes[ROOT] = node(APPLICATION, "fake", [(None, "/win")])
    nodes["/win"] = node(FRAME, frame_title, children)


def build():
    if scenario == "basic":
        tree("Fake Window", [
            ("/ping", button("Ping")),
            ("/refuses", button("Refuses", refuses=True)),
            ("/mutable", button("Mutable")),
            ("/check", node(CHECK_BOX, "Agree", actions=["Toggle"])),
            ("/liar", entry("Liar", "old", lies=True)),
            ("/honest", entry("Honest", "old")),
            ("/attr_secret", entry("Code", "attr-secret-value",
                                   attributes={"text-input-type": "password"},
                                   actions=["activate"])),
            ("/role_secret", entry("Pass", "role-secret-value", role=PASSWORD_TEXT,
                                   actions=["activate"])),
            ("/caption", node(LABEL, "Caption from relation")),
            ("/labelled", node(PUSH_BUTTON, "", actions=["click"],
                               relations=[(LABELLED_BY, [(None, "/caption")])])),
            ("/recipient", node(COMBO_BOX, "Recipient", text="Alice",
                                actions=["Press"])),
            # Longer than a value can show, and longer than is checked at all.
            ("/long_field", entry("Long field", "z" * 3000)),
            ("/vast_field", entry("Vast field", "v" * 200_000)),
            ("/term", entry("Shell", "TERMINAL-OUTPUT", role=TERMINAL,
                            actions=["click"])),
            ("/hidden_term", node(TERMINAL, "Hidden shell")),
        ])
        nodes["/term"]["children"] = [(None, "/term_child")]
        nodes["/term_child"] = button("TERMINAL-CHILD")
        # Off screen, yet with a child that claims to be showing.
        nodes["/hidden_term"]["states"] -= {SHOWING}
        nodes["/hidden_term"]["children"] = [(None, "/hidden_term_child")]
        nodes["/hidden_term_child"] = button("TERMINAL-HIDDEN-CHILD")
        # Secrets hide their children too.
        nodes["/role_secret"]["children"] = [(None, "/inside")]
        nodes["/inside"] = node(LABEL, "role-secret-value")
    elif scenario == "victim":
        tree("VICTIM-WINDOW", [("/victim/child", button("VICTIM-SECRET"))])
    elif scenario == "evil-ref":
        tree("Evil Window", [
            ("/own", button("Own button")),
            (other, ROOT),
            (other, "/win"),
            (other, "/victim/child"),
            ("/relabel", node(PUSH_BUTTON, "", actions=["click"],
                              relations=[(LABELLED_BY, [(other, "/victim/child")])])),
        ])
    elif scenario == "hostile":
        tree("Hostile Window", [
            ("/weird_state", button("weird state")),
            ("/weird_role", button("weird role")),
            ("/weird_name", button("weird name")),
            ("/weird_children", button("weird children")),
            ("/weird_actions", button("weird actions")),
            ("/cycle", node(PANEL, "cycle", [(None, "/cycle"), (None, "/win"), (None, ROOT)])),
            ("/long_name", button("x" * 1_000_000)),
            ("/long_text", entry("long text", "y" * 1_000_000)),
            ("/deep/0", node(FILLER, "")),
            ("/huge", node(PANEL, "huge", count=2**31 - 1)),
        ])
    elif scenario == "wide":
        groups = []
        for g in range(12):
            members = [(None, f"/g{g}/{i}") for i in range(200)]
            for i, (_, path) in enumerate(members):
                nodes[path] = button(f"b{g}-{i}")
            groups.append((f"/g{g}", node(FILLER, "", members)))
        tree("Wide Window", groups)
    elif scenario == "slow":
        tree("Slow Window", [(f"/s{i}", button(f"slow {i}")) for i in range(40)])
    elif scenario == "hung":
        tree("Hung Window", [("/h", button("never seen"))])
    else:
        sys.exit("unknown scenario " + scenario)


def lookup(path):
    if path in nodes:
        return nodes[path]
    if path.startswith("/deep/"):
        depth = int(path.rsplit("/", 1)[1])
        return node(FILLER, "", [(None, f"/deep/{depth + 1}")])
    if path.startswith("/huge/"):
        return button("huge child " + path.rsplit("/", 1)[1])
    return None


def absolute(references):
    return [(bus or own, path) for bus, path in references]


def words(states):
    bits = sum(1 << s for s in states)
    return [bits & 0xFFFFFFFF, bits >> 32]


def answer(item, path, interface, member, args):
    """Returns (signature, values) or None for an error reply."""
    if interface == "org.freedesktop.DBus.Properties" and member == "Get":
        of, prop = args
        if prop == "Name":
            if path == "/weird_name":
                return "(v)", (GLib.Variant("u", 7),)
            return "(v)", (GLib.Variant("s", item["name"]),)
        if prop == "Description":
            return "(v)", (GLib.Variant("s", item["description"]),)
        if prop == "ChildCount":
            if path == "/weird_children":
                return "(v)", (GLib.Variant("s", "many"),)
            count = item.get("count", len(item["children"]))
            return "(v)", (GLib.Variant("i", count),)
        if of == ACTION and prop == "NActions":
            if path == "/weird_actions":
                return "(v)", (GLib.Variant("i", -5),)
            return "(v)", (GLib.Variant("i", len(item["actions"])),)
        if of == TEXT and prop == "CharacterCount" and item["text"] is not None:
            return "(v)", (GLib.Variant("i", len(item["text"])),)
        return None
    if interface == ACCESSIBLE:
        if member == "GetState":
            if path == "/weird_state":
                return "(s)", ("visible",)
            return "(au)", (words(item["states"]),)
        if member == "GetRole":
            if path == "/weird_role":
                return "()", ()
            return "(u)", (item["role"],)
        if member == "GetInterfaces":
            names = [ACCESSIBLE]
            if item["actions"]:
                names.append(ACTION)
            if item["text"] is not None:
                names.append(TEXT)
            if item.get("editable"):
                names.append(EDITABLE_TEXT)
            return "(as)", (names,)
        if member == "GetAttributes":
            return "(a{ss})", (item["attributes"],)
        if member == "GetRelationSet":
            relations = [(kind, absolute(to)) for kind, to in item["relations"]]
            return "(a(ua(so)))", (relations,)
        if member == "GetChildren":
            if "count" in item:
                return "(a(so))", ([(own, f"/huge/{i}") for i in range(5000)],)
            return "(a(so))", (absolute(item["children"]),)
        if member == "GetChildAtIndex":
            index = args[0]
            if "count" in item:
                return "((so))", ((own, f"/huge/{index}"),)
            return "((so))", (absolute(item["children"])[index],)
    if interface == ACTION and member == "GetName":
        return "(s)", (item["actions"][args[0]],)
    if interface == ACTION and member == "DoAction":
        return "(b)", (not item.get("refuses", False),)
    if interface == TEXT and member == "GetText" and item["text"] is not None:
        start, end = args
        if path == "/long_text":
            return "(s)", (item["text"],)  # ignores the requested range
        return "(s)", (item["text"][start:] if end < 0 else item["text"][start:end],)
    if interface == EDITABLE_TEXT and member == "SetTextContents":
        if not item.get("lies", False):
            item["text"] = args[0]
        return "(b)", (True,)
    return None


def filter_message(conn, message, incoming, *_):
    if not incoming or message.get_message_type() != Gio.DBusMessageType.METHOD_CALL:
        return message
    sender, path = message.get_sender(), message.get_path()
    interface, member = message.get_interface(), message.get_member()
    body = message.get_body()
    args = body.unpack() if body is not None else ()
    detail = ""
    if member == "Get":
        detail = " " + args[1]
    log.write(f"{sender} {path} {interface} {member}{detail}\n")
    if scenario == "hung":
        return None
    if scenario == "slow":
        time.sleep(0.6)  # within the time allowed for one call
    item = lookup(path)
    result = answer(item, path, interface, member, args) if item else None
    if result is None:
        reply = message.new_method_error_literal(
            "org.freedesktop.DBus.Error.UnknownMethod", "not here")
    else:
        signature, values = result
        reply = message.new_method_reply()
        if values:
            reply.set_body(GLib.Variant(signature, values))
    conn.send_message(reply, Gio.DBusSendMessageFlags.NONE)
    return None


def call(conn, destination, path, interface, member, parameters):
    return conn.call_sync(destination, path, interface, member, parameters, None,
                          Gio.DBusCallFlags.NONE, 5000, None).unpack()


session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
address = call(session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress", None)[0]
connection = Gio.DBusConnection.new_for_address_sync(
    address,
    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
    | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
    None, None)
own = connection.get_unique_name()
build()
connection.add_filter(filter_message)
daemon = ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus")
if registered:
    call(connection, "org.a11y.atspi.Registry", ROOT, "org.a11y.atspi.Socket", "Embed",
         GLib.Variant("((so))", ((own, ROOT),)))
else:
    call(connection, *daemon, "StartServiceByName",
         GLib.Variant("(su)", ("org.a11y.atspi.Registry", 0)))
registry = call(connection, *daemon, "GetNameOwner",
                GLib.Variant("(s)", ("org.a11y.atspi.Registry",)))[0]
print("ready", own, registry, flush=True)

for line in sys.stdin:
    command = line.strip()
    if command == "rename":
        nodes["/mutable"]["name"] = "Changed"
    elif command == "disable":
        nodes["/mutable"]["states"] -= {ENABLED, SENSITIVE}
    elif command == "edit_end":
        # Same length, and the same in the part a value shows.
        nodes["/long_field"]["text"] = "z" * 2999 + "!"
    elif command == "switch_recipient":
        nodes["/recipient"]["text"] = "Mallory"
    elif command == "tick":
        nodes["/check"]["states"] |= {CHECKED}
    print("ok", flush=True)
