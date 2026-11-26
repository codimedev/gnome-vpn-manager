use std::{io, path::Path, process::Stdio, time::Duration};

use tokio::{process::Command, time::timeout};
use vpn_common::{Backend, Connection};
use zbus::fdo;

async fn run(program: &str, args: &[&str]) -> io::Result<std::process::Output> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    timeout(Duration::from_secs(22), command.output())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, program))?
}

fn checked(output: std::process::Output, operation: &str) -> fdo::Result<String> {
    if !output.status.success() {
        return Err(fdo::Error::Failed(format!(
            "{operation}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8(output.stdout)
        .map_err(|_| fdo::Error::Failed(format!("{operation}: invalid UTF-8")))
}

fn failure(error: io::Error) -> fdo::Error {
    fdo::Error::Failed(error.to_string())
}

fn nm_fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut escaped = false;
    for character in line.chars() {
        match (escaped, character) {
            (false, '\\') => escaped = true,
            (false, ':') => fields.push(String::new()),
            _ => {
                fields.last_mut().unwrap().push(character);
                escaped = false;
            }
        }
    }
    fields
}

fn valid_interface(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.+-".contains(&byte))
}

async fn network_manager() -> fdo::Result<Vec<Connection>> {
    let output = match run(
        "nmcli",
        &[
            "-t",
            "-e",
            "yes",
            "-f",
            "UUID,TYPE,NAME,DEVICE",
            "connection",
            "show",
        ],
    )
    .await
    {
        Ok(output) => output,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failure(error)),
    };
    let data = checked(output, "NetworkManager")?;
    Ok(data
        .lines()
        .filter_map(|line| {
            let fields = nm_fields(line);
            let [uuid, kind, name, device] = fields.as_slice() else {
                return None;
            };
            if kind != "wireguard" {
                return None;
            }
            let active = !device.is_empty() && device != "--";
            Some(Connection {
                id: format!("nm:{uuid}"),
                name: name.clone(),
                interface: active.then(|| device.clone()),
                backend: Backend::NetworkManager,
                active,
            })
        })
        .collect())
}

async fn wg_quick() -> fdo::Result<Vec<Connection>> {
    let directory = match std::fs::read_dir(Path::new("/etc/wireguard")) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failure(error)),
    };
    let mut connections = Vec::new();
    for entry in directory {
        let entry = entry.map_err(failure)?;
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("conf") {
            continue;
        }
        let Some(name) = path
            .file_stem()
            .and_then(|value| value.to_str())
            .filter(|name| valid_interface(name))
        else {
            continue;
        };
        let unit = format!("wg-quick@{name}.service");
        let output = run(
            "systemctl",
            &["show", "-p", "LoadState", "-p", "ActiveState", &unit],
        )
        .await
        .map_err(failure)?;
        let state = checked(output, "systemd")?;
        if !state.lines().any(|line| line == "LoadState=loaded") {
            continue;
        }
        connections.push(Connection {
            id: format!("wg:{name}"),
            name: name.to_owned(),
            interface: Some(name.to_owned()),
            backend: Backend::WgQuick,
            active: state.lines().any(|line| line == "ActiveState=active"),
        });
    }
    Ok(connections)
}

pub async fn list() -> fdo::Result<Vec<Connection>> {
    let (nm, wg) = tokio::join!(network_manager(), wg_quick());
    let mut connections = match (nm, wg) {
        (Ok(mut nm), Ok(wg)) => {
            nm.extend(wg);
            nm
        }
        (Ok(list), Err(error)) | (Err(error), Ok(list)) if !list.is_empty() => {
            eprintln!("{error}");
            list
        }
        (Err(error), _) | (_, Err(error)) => return Err(error),
    };
    connections.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(connections)
}

pub async fn set_active(id: &str, active: bool) -> fdo::Result<()> {
    let connection = list()
        .await?
        .into_iter()
        .find(|connection| connection.id == id)
        .ok_or_else(|| fdo::Error::InvalidArgs("Unknown WireGuard connection".into()))?;
    if connection.active == active {
        return Ok(());
    }

    let output = match connection.backend {
        Backend::NetworkManager => {
            let uuid = connection.id.strip_prefix("nm:").unwrap();
            let settings = run(
                "nmcli",
                &["-g", "connection.type", "connection", "show", "uuid", uuid],
            )
            .await
            .map_err(failure)?;
            if checked(settings, "NetworkManager")?.trim() != "wireguard" {
                return Err(fdo::Error::InvalidArgs(
                    "The connection is no longer a WireGuard profile".into(),
                ));
            }
            let action = if active { "up" } else { "down" };
            run("nmcli", &["-w", "20", "connection", action, "uuid", uuid]).await
        }
        Backend::WgQuick => {
            let unit = format!("wg-quick@{}.service", connection.name);
            let action = if active { "start" } else { "stop" };
            run("systemctl", &[action, &unit]).await
        }
    }
    .map_err(failure)?;
    checked(output, "WireGuard connection")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nmcli_profiles_with_colons_and_backslashes() {
        assert_eq!(
            nm_fields(r"uuid:wireguard:Office\: VPN\\remote:wg0"),
            ["uuid", "wireguard", r"Office: VPN\remote", "wg0"]
        );
    }

    #[test]
    fn validates_wg_quick_interface_names() {
        assert!(valid_interface("wg-office.1"));
        for name in ["", ".", "..", "../wg0", "wg0@other", "interface-too-long"] {
            assert!(!valid_interface(name));
        }
    }
}
