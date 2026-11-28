//! `nm-v2ray-auth-dialog` — secret-agent helper for gnome-shell.
//!
//! When gnome-control-center opens a VPN profile, NetworkManager asks the
//! secret agent (gnome-shell) for the stored secrets. For VPN connections the
//! agent does not show a generic dialog: it spawns the plugin's `auth-dialog`
//! and speaks the old-style line protocol with it. If the plugin declares no
//! `auth-dialog`, the request hangs for 25 seconds and the profile editor shows
//! an endless spinner.
//!
//! The subscription URL lives in `vpn.data`, so there is nothing to ask for:
//! this helper reads the connection keyfile from stdin until `DONE` and exits
//! successfully, which tells the agent "no secrets, user confirmed".
//!
//! Protocol reference: gnome-shell `js/ui/components/networkAgent.js`
//! (`VPNRequestHandler`), old-style mode.

use std::io::{BufRead, BufReader};

fn main() {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut line = String::new();

    // Consume the connection keyfile: DATA_KEY/DATA_VAL/SECRET_KEY/SECRET_VAL
    // blocks terminated by a blank line, then DONE.
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if line.trim_end() == "DONE" {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    // Exit status 0 with no output means "CONFIRMED, no secrets provided".
}
