#!/usr/bin/env python3
"""Inspect what the app exposes to screen readers over AT-SPI.

    a11y-tree.py dump  [--pid PID | --name NAME]   print the accessible tree
    a11y-tree.py check [--pid PID | --name NAME] [--surface S ...]
                                                   assert the expected roles and
                                                   names; exit 1 on any failure
    a11y-tree.py gate BINARY                       launch BINARY under X11 with a
                                                   scratch config, check every
                                                   surface (opening the command
                                                   palette with ctrl+k), stop it

gpui reports its UI through AccessKit, which registers on the session's
AT-SPI bus only while assistive technology is enabled (org.a11y.Status
IsEnabled). Both commands turn that on if it is off and restore it on exit.

Run from the devenv shell (it provides pygobject and the Atspi typelib);
`just a11y-dump` and `just a11y-check` wrap this.
"""

from __future__ import annotations

import argparse
import json
import re
import os
import subprocess
import tempfile
import sys
import time
from dataclasses import dataclass, field

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

# Roles a user can land on or activate: each must have a name.
INTERACTIVE = {
    Atspi.Role.PUSH_BUTTON,
    Atspi.Role.TOGGLE_BUTTON,
    Atspi.Role.CHECK_BOX,
    Atspi.Role.RADIO_BUTTON,
    Atspi.Role.MENU_ITEM,
    Atspi.Role.LINK,
    Atspi.Role.LIST_ITEM,
    Atspi.Role.TREE_ITEM,
    Atspi.Role.TABLE_ROW,
    Atspi.Role.PAGE_TAB,
    Atspi.Role.COMBO_BOX,
    Atspi.Role.ENTRY,
}


# --- the a11y bus switch ---------------------------------------------------

def _busctl(*args: str) -> str:
    return subprocess.run(
        ["busctl", "--user", *args], check=True, capture_output=True, text=True
    ).stdout.strip()


def a11y_enabled() -> bool:
    out = _busctl("get-property", "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Status", "IsEnabled")
    return out.endswith("true")


def set_a11y_enabled(on: bool) -> None:
    _busctl("set-property", "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Status",
            "IsEnabled", "b", "true" if on else "false")


# --- walking the tree -------------------------------------------------------

@dataclass
class Node:
    role: Atspi.Role
    role_name: str
    name: str
    description: str
    states: set[str]
    attrs: dict[str, str]
    text: str
    depth: int
    children: list["Node"] = field(default_factory=list)

    def walk(self):
        yield self
        for c in self.children:
            yield from c.walk()

    def label(self) -> str:
        parts = [self.role_name]
        if self.name:
            parts.append(repr(self.name))
        if self.text and self.text != self.name:
            t = self.text.replace("\n", " ")
            parts.append(f"text={t[:60]!r}{'…' if len(t) > 60 else ''}")
        if self.description:
            parts.append(f"desc={self.description!r}")
        pos = self.attrs.get("posinset"), self.attrs.get("setsize")
        if any(pos):
            parts.append(f"({pos[0] or '?'} of {pos[1] or '?'})")
        if "level" in self.attrs:
            parts.append(f"level={self.attrs['level']}")
        shown = sorted(self.states & {"focusable", "focused", "selected", "expandable",
                                      "expanded", "collapsed", "checked", "editable"})
        if shown:
            parts.append("[" + " ".join(shown) + "]")
        return "  " * self.depth + " ".join(parts)


def _states(acc) -> set[str]:
    ss = acc.get_state_set()
    return {Atspi.StateType(s).value_nick for s in ss.get_states()}


def _text(acc) -> str:
    try:
        t = acc.get_text_iface()
        if t is None:
            return ""
        return Atspi.Text.get_text(t, 0, Atspi.Text.get_character_count(t)) or ""
    except Exception:
        return ""


def build(acc, depth: int = 0, limit: int = 20000, seen: list[int] | None = None) -> Node:
    seen = seen if seen is not None else [0]
    seen[0] += 1
    try:
        attrs = acc.get_attributes() or {}
    except Exception:
        attrs = {}
    node = Node(
        role=acc.get_role(),
        role_name=acc.get_role_name(),
        name=acc.get_name() or "",
        description=acc.get_description() or "",
        states=_states(acc),
        attrs=dict(attrs),
        text=_text(acc),
        depth=depth,
    )
    for i in range(acc.get_child_count()):
        if seen[0] >= limit:
            break
        child = acc.get_child_at_index(i)
        if child is not None:
            node.children.append(build(child, depth + 1, limit, seen))
    return node


def find_app(pid: int | None, name: str | None, timeout: float):
    """The app's root accessible, waiting for it to register."""
    deadline = time.monotonic() + timeout
    while True:
        desktop = Atspi.get_desktop(0)
        seen = []
        for i in range(desktop.get_child_count()):
            app = desktop.get_child_at_index(i)
            if app is None:
                continue
            try:
                app_pid, app_name = app.get_process_id(), app.get_name() or ""
            except Exception:
                continue
            seen.append(f"{app_name} (pid {app_pid})")
            if pid is not None and app_pid == pid:
                return app
            if name is not None and name.lower() in app_name.lower():
                return app
        if time.monotonic() > deadline:
            sys.exit("app not found on the a11y bus; registered apps:\n  " + "\n  ".join(seen))
        time.sleep(0.5)


# --- checks -----------------------------------------------------------------

class Report:
    def __init__(self):
        self.rows: list[tuple[str, str, str]] = []

    def add(self, surface: str, ok: bool | None, what: str):
        self.rows.append((surface, {True: "PASS", False: "FAIL", None: "WARN"}[ok], what))

    @property
    def failed(self) -> bool:
        return any(r[1] == "FAIL" for r in self.rows)

    def print(self):
        for surface, verdict, what in self.rows:
            print(f"{verdict}  {surface:<10} {what}")


def by_role(root: Node, *roles: Atspi.Role) -> list[Node]:
    return [n for n in root.walk() if n.role in roles]


def check_names(root: Node, r: Report):
    unnamed = [n for n in root.walk() if n.role in INTERACTIVE and not (n.name or n.text)]
    r.add("all", not unnamed,
          f"every interactive node has a name ({len(unnamed)} unnamed"
          + (f", e.g. {unnamed[0].role_name}" if unnamed else "") + ")")


def check_window(root: Node, r: Report):
    frames = by_role(root, Atspi.Role.FRAME, Atspi.Role.WINDOW)
    r.add("window", bool(frames and frames[0].name), "window exposed with a title")
    focusable = [n for n in root.walk() if "focusable" in n.states]
    r.add("window", len(focusable) > 0, f"focusable nodes exposed ({len(focusable)})")


def check_tree(root: Node, r: Report):
    trees = by_role(root, Atspi.Role.TREE, Atspi.Role.TREE_TABLE)
    r.add("mailboxes", bool(trees), "mailbox tree exposed with role tree")
    items = by_role(root, Atspi.Role.TREE_ITEM)
    r.add("mailboxes", len(items) > 1 and all(i.name for i in items),
          f"mailboxes are named tree items ({len(items)})")
    r.add("mailboxes", any("selected" in i.states for i in items), "the open folder reports selected")
    nested = [i for i in items if any(c.role == Atspi.Role.TREE_ITEM for c in list(i.walk())[1:])]
    r.add("mailboxes", bool(nested), f"subfolders nest under their parent ({len(nested)} parents)")
    r.add("mailboxes", all("posinset" in i.attrs for i in items),
          "every tree item reports its position among its siblings")
    # AccessKit's AT-SPI adapter drops expanded state and level (AccessKit
    # #824, PR #665), so these warn until that lands instead of failing.
    r.add("mailboxes", True if any("expandable" in i.states for i in items) else None,
          "folders with children report expanded/collapsed (AccessKit #665)")
    r.add("mailboxes", True if any("level" in i.attrs for i in items) else None,
          "tree items report their level (AccessKit #665)")


def check_list(root: Node, r: Report):
    lists = by_role(root, Atspi.Role.LIST, Atspi.Role.LIST_BOX, Atspi.Role.TABLE)
    r.add("messages", bool(lists), "message list exposed as list/listbox/table")
    r.add("messages", bool(lists) and all(x.name for x in lists), "message list named after its folder")
    # Orca counts only the rows built (those on screen), so the name carries the total.
    r.add("messages", bool(lists) and all(re.search(r", (\d+ messages?|empty)$", x.name or "") for x in lists),
          'message list name carries its size ("Inbox, 365 messages")')
    rows = by_role(root, Atspi.Role.LIST_ITEM, Atspi.Role.TABLE_ROW)
    r.add("messages", len(rows) > 1 and all(x.name or x.text for x in rows),
          f"message rows are named items ({len(rows)})")
    r.add("messages", any("setsize" in x.attrs for x in rows),
          'rows report position in set ("3 of 120")')
    r.add("messages", any("selected" in x.states for x in rows), "selected row reports selected")


def check_reader(root: Node, r: Report):
    docs = by_role(root, Atspi.Role.DOCUMENT_FRAME, Atspi.Role.DOCUMENT_TEXT,
                   Atspi.Role.DOCUMENT_EMAIL, Atspi.Role.ARTICLE)
    r.add("reader", bool(docs), "reading pane exposed as a document/article")
    buttons = [b for d in docs for b in d.walk() if b.role == Atspi.Role.PUSH_BUTTON]
    r.add("reader", bool(buttons) and all(b.name for b in buttons),
          f"reader action buttons are named ({len(buttons)})")
    # A plain body is paragraph nodes; markdown and real mail, TextView's own
    # document with its text. The open message's length doesn't matter.
    body = [n for d in docs for n in list(d.walk())[1:]
            if (n.role == Atspi.Role.PARAGRAPH and n.name)
            or (n.role in (Atspi.Role.DOCUMENT_FRAME, Atspi.Role.DOCUMENT_TEXT) and n.text)]
    r.add("reader", bool(body), "the open message's body text is readable")


def check_toolbar(root: Node, r: Report):
    buttons = by_role(root, Atspi.Role.PUSH_BUTTON, Atspi.Role.TOGGLE_BUTTON)
    named = [b for b in buttons if b.name]
    r.add("toolbar", len(named) >= 3, f"toolbar buttons with labels ({len(named)}/{len(buttons)})")


def check_announcer(root: Node, r: Report):
    regions = by_role(root, Atspi.Role.STATUS_BAR)
    r.add("announcer", len(regions) == 1,
          f"one live region announces results and notices ({len(regions)} status nodes)")


def check_palette(root: Node, r: Report):
    entries = by_role(root, Atspi.Role.ENTRY, Atspi.Role.TEXT)
    r.add("palette", any("focused" in e.states for e in entries), "palette input exposed and focused")
    results = by_role(root, Atspi.Role.LIST_ITEM, Atspi.Role.MENU_ITEM)
    r.add("palette", len(results) > 1, f"palette results exposed as items ({len(results)})")


CHECKS = {
    "window": check_window,
    "names": check_names,
    "mailboxes": check_tree,
    "messages": check_list,
    "reader": check_reader,
    "toolbar": check_toolbar,
    "announcer": check_announcer,
    "palette": check_palette,
}
DEFAULT_SURFACES = ["window", "names", "mailboxes", "messages", "reader", "toolbar", "announcer"]


def run_checks(root: Node, surfaces, report: Report):
    for s in surfaces:
        CHECKS[s](root, report)


def gate(binary: str, timeout: float) -> int:
    """Launch our own instance, check it, and stop only that instance."""
    if not os.environ.get("DISPLAY"):
        sys.exit("gate needs an X11 display (xwayland) to send keys with xdotool")
    env = dict(os.environ)
    env.pop("WAYLAND_DISPLAY", None)  # X11, so xdotool can target the window
    with tempfile.TemporaryDirectory(prefix="a11y-gate-") as cfg:
        env["XDG_CONFIG_HOME"] = cfg  # never touch the user's layout or settings
        # Ask for a maximized window: a narrow one has no reading pane (the
        # message opens in a window of its own), and a tiling compositor
        # may hand a new window half the screen.
        os.makedirs(os.path.join(cfg, "narwhal"))
        with open(os.path.join(cfg, "narwhal", "layout.json"), "w") as f:
            json.dump({"window": {"x": 0, "y": 0, "width": 1600, "height": 1000,
                                  "maximized": True}}, f)
        proc = subprocess.Popen([binary], env=env)
        try:
            report = Report()
            app = find_app(proc.pid, None, timeout)
            time.sleep(1.5)
            win = subprocess.run(["xdotool", "search", "--sync", "--pid", str(proc.pid)],
                                 capture_output=True, text=True).stdout.split()
            root = None
            if win:
                # Open a message, so the list has a selection and the reader
                # a message. A key sent right after activation can be lost,
                # so send it again until a row is selected.
                subprocess.run(["xdotool", "windowactivate", "--sync", win[-1]], check=False)
                for _ in range(5):
                    subprocess.run(["xdotool", "key", "--window", win[-1], "j"], check=False)
                    time.sleep(1.0)
                    root = build(find_app(proc.pid, None, timeout))
                    if any("selected" in n.states
                           for n in by_role(root, Atspi.Role.LIST_ITEM)):
                        break
                else:
                    report.add("setup", False, "pressing j never selected a message")
            root = root or build(find_app(proc.pid, None, timeout))
            if win and not by_role(root, Atspi.Role.DOCUMENT_FRAME):
                # A window too narrow for three panes (a tiling compositor
                # may give it half the screen) has no reading pane: Enter
                # opens the message in a window of its own, which the
                # reader checks then cover.
                report.add("setup", None, "no reading pane (narrow window): "
                           "checking the reader in a message window")
                subprocess.run(["xdotool", "key", "--window", win[-1], "Return"], check=False)
                time.sleep(2.0)
                root = build(find_app(proc.pid, None, timeout))
            run_checks(root, DEFAULT_SURFACES, report)

            if win:
                # Back to the main window, in case a message window opened.
                subprocess.run(["xdotool", "windowactivate", "--sync", win[-1]], check=False)
                subprocess.run(["xdotool", "key", "--window", win[-1], "ctrl+k"], check=False)
                time.sleep(1.0)
                run_checks(build(find_app(proc.pid, None, timeout)), ["palette"], report)
            else:
                report.add("palette", False, "could not find the X11 window to open the palette")
            report.print()
            return 1 if report.failed else 0
        finally:
            proc.terminate()
            try:
                proc.wait(5)
            except subprocess.TimeoutExpired:
                proc.kill()


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("command", choices=["dump", "check", "gate"])
    ap.add_argument("binary", nargs="?", help="gate: the app binary to launch")
    ap.add_argument("--pid", type=int)
    ap.add_argument("--name", default=None, help="substring of the AT-SPI app name")
    ap.add_argument("--surface", action="append", choices=sorted(CHECKS),
                    help="checks to run (default: all but palette)")
    ap.add_argument("--timeout", type=float, default=15.0, help="seconds to wait for the app")
    args = ap.parse_args()
    if args.pid is None and args.name is None:
        args.name = "email"

    was_enabled = a11y_enabled()
    if not was_enabled:
        set_a11y_enabled(True)
    try:
        if args.command == "gate":
            if not args.binary:
                ap.error("gate needs the app binary")
            return gate(args.binary, args.timeout)
        app = find_app(args.pid, args.name, args.timeout)
        # Give AccessKit a frame or two to send the first tree after activation.
        time.sleep(1.0)
        root = build(app)
        if args.command == "dump":
            for n in root.walk():
                print(n.label())
            return 0
        report = Report()
        run_checks(root, args.surface or DEFAULT_SURFACES, report)
        report.print()
        return 1 if report.failed else 0
    finally:
        if not was_enabled:
            set_a11y_enabled(False)


if __name__ == "__main__":
    sys.exit(main())
