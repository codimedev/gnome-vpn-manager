#!/usr/bin/env python3
"""Minimal D-Bus caller for smoke tests.

Usage: dbus-call.py ADDRESS DEST PATH INTERFACE METHOD [string-arg ...]

Calls a method that returns a single string and prints the string verbatim.
That avoids parsing GVariant text reprs (and its quoting rules) in shell.
"""

import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

TIMEOUT_MS = 120_000


def main() -> int:
    if len(sys.argv) < 6:
        print(__doc__, file=sys.stderr)
        return 2

    address, dest, path, interface, method = sys.argv[1:6]
    args = sys.argv[6:]
    params = GLib.Variant.new_tuple(*[GLib.Variant("s", arg) for arg in args])

    try:
        connection = Gio.DBusConnection.new_for_address_sync(
            address,
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
    except GLib.Error as error:
        print(f"dbus connect error: {error.message}", file=sys.stderr)
        return 1

    try:
        reply = connection.call_sync(
            dest,
            path,
            interface,
            method,
            params,
            GLib.VariantType.new("(s)"),
            Gio.DBusCallFlags.NONE,
            TIMEOUT_MS,
            None,
        )
    except GLib.Error as error:
        print(f"dbus call error: {error.message}", file=sys.stderr)
        return 1

    sys.stdout.write(reply.unpack()[0])
    return 0


if __name__ == "__main__":
    sys.exit(main())
