//! `nm-v2ray-approute` — per-application split tunnelling worker.
//!
//! NetworkManager starts the VPN plugin with `ProtectControlGroups=yes`, so the
//! plugin cannot create cgroups itself. This binary is launched by the plugin
//! through a transient systemd unit, where control groups are writable:
//!
//! 1. a cgroup v2 `/sys/fs/cgroup/nm-v2ray-direct` is created;
//! 2. an nftables chain marks packets of that cgroup (`0x6e6d`);
//! 3. a policy rule routes marked packets through the physical uplink;
//! 4. a scan moves matching processes (and their children) into the cgroup.
//!
//! `nm-v2ray-approute cleanup` is wired as `ExecStopPost`, so the table, rule,
//! route and cgroup are removed even when the worker is killed.
//!
//! Two cgroup v2 details matter:
//!
//! - a socket keeps the cgroup it was created in, so moving a running process
//!   affects its new connections, not the ones already open;
//! - nftables resolves `socket cgroupv2` paths to IDs when the ruleset is
//!   loaded, so the cgroup must exist first and the table must be deleted before
//!   the cgroup is removed.

use std::fs;
use std::io::Write;
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const DIRECT_NAME: &str = "direct";
const NFT_TABLE: &str = "nmv2ray_apps";
const ROUTE_TABLE: &str = "63100";
const FWMARK: &str = "0x6e6d/0xffff";
const MARK: &str = "0x6e6d";
const RULE_PREF: &str = "100";
/// Processes are re-scanned often enough to catch a freshly launched app, but
/// rarely enough to stay invisible in `top`.
const SCAN_INTERVAL: Duration = Duration::from_secs(1);

/// Set from the SIGTERM/SIGINT handler; the worker then performs a clean
/// teardown before exiting.
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn request_stop(_signal: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(
            libc::SIGTERM,
            request_stop as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            request_stop as *const () as libc::sighandler_t,
        );
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DirectError {
    #[error("no applications selected")]
    NoApps,
    #[error("no physical default route found")]
    NoUplink,
    #[error("cannot create the direct cgroup: {0}")]
    Cgroup(String),
    #[error("cannot install the nftables rule: {0}")]
    Nft(String),
    #[error("cannot install the policy route: {0}")]
    Route(String),
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::env::var_os("NO_COLOR").is_none())
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("run") => match apps_from_args(&args[1..]).and_then(run) {
            Ok(()) => 0,
            Err(error) => {
                tracing::error!("{error}");
                if let Some(relative) = cgroup_relative() {
                    cleanup(&relative);
                }
                1
            }
        },
        Some("cleanup") => {
            if let Some(relative) = cgroup_relative() {
                cleanup(&relative);
            }
            0
        }
        _ => {
            eprintln!("usage: nm-v2ray-approute run --apps NAME[,NAME...]");
            eprintln!("       nm-v2ray-approute cleanup");
            2
        }
    };
    std::process::exit(code);
}

fn apps_from_args(args: &[String]) -> Result<Vec<String>, DirectError> {
    let mut apps = Vec::new();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--apps" {
            index += 1;
            let Some(value) = args.get(index) else {
                return Err(DirectError::NoApps);
            };
            apps = normalize(&value.split(',').map(str::to_string).collect::<Vec<_>>());
        }
        index += 1;
    }

    if apps.is_empty() {
        return Err(DirectError::NoApps);
    }
    Ok(apps)
}

fn run(apps: Vec<String>) -> Result<(), DirectError> {
    install_signal_handlers();
    let relative = setup()?;
    tracing::info!(
        applications = apps.len(),
        cgroup = %relative,
        "application routing is active"
    );

    while !STOP.load(Ordering::Relaxed) {
        move_matching_processes(&apps, &cgroup_path(&relative));
        // Short sleeps so a stop request is handled promptly.
        for _ in 0..SCAN_INTERVAL.as_millis() / 100 {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    cleanup(&relative);
    Ok(())
}

fn setup() -> Result<String, DirectError> {
    let uplink = uplink().ok_or(DirectError::NoUplink)?;
    let relative = cgroup_relative()
        .ok_or_else(|| DirectError::Cgroup("cannot determine the unit cgroup".to_string()))?;
    let cgroup = cgroup_path(&relative);

    // A previous crash may have left a table, rule or cgroup behind.
    cleanup(&relative);

    fs::create_dir_all(&cgroup).map_err(|error| DirectError::Cgroup(error.to_string()))?;

    if let Err(error) =
        install_route(&uplink).and_then(|()| install_nft(&relative, &uplink.interface))
    {
        cleanup(&relative);
        return Err(error);
    }

    Ok(relative)
}

/// The cgroup of this process, relative to the cgroup root.
///
/// The worker is started with `Delegate=yes`, so it may create children inside
/// its own unit cgroup, but not in the root cgroup: systemd owns that and mounts
/// it read-only (`dr-xr-xr-x`).
fn own_cgroup() -> Option<String> {
    let content = fs::read_to_string("/proc/self/cgroup").ok()?;
    parse_own_cgroup(&content)
}

fn parse_own_cgroup(content: &str) -> Option<String> {
    content.lines().find_map(|line| {
        let path = line.strip_prefix("0::")?.trim().trim_start_matches('/');
        (!path.is_empty()).then(|| path.to_string())
    })
}

/// `<unit cgroup>/direct`, the cgroup that is marked by nftables.
fn cgroup_relative() -> Option<String> {
    own_cgroup().map(|cgroup| format!("{cgroup}/{DIRECT_NAME}"))
}

fn cgroup_path(relative: &str) -> std::path::PathBuf {
    Path::new(CGROUP_ROOT).join(relative)
}

fn normalize(apps: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for app in apps {
        let app = app.trim();
        // Executable names only: no paths, no separators that could confuse the
        // scanner or become surprising `/proc` lookups.
        if app.is_empty()
            || app.contains('/')
            || app.contains(',')
            || app.chars().any(|c| c.is_control())
            || result.iter().any(|existing| existing == app)
        {
            continue;
        }
        result.push(app.to_string());
    }
    result
}

#[derive(Debug, PartialEq, Eq)]
struct Uplink {
    interface: String,
    gateway: Option<Ipv4Addr>,
}

fn uplink() -> Option<Uplink> {
    let routes = fs::read_to_string("/proc/net/route").ok()?;
    parse_uplink(&routes)
}

/// Picks the default route that does not belong to a tunnel.
///
/// `/proc/net/route` prints addresses as hex in network byte order, so the
/// gateway is read as a little-endian u32 to turn `0100A8C0` into `192.168.0.1`.
fn parse_uplink(routes: &str) -> Option<Uplink> {
    let mut best: Option<(u32, Uplink)> = None;

    for line in routes.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 8 || fields[1] != "00000000" {
            continue;
        }

        let interface = fields[0];
        if interface == "lo"
            || interface.starts_with("nmv2ray")
            || interface.starts_with("tun")
            || interface.starts_with("tap")
        {
            continue;
        }

        let metric: u32 = fields[6].parse().unwrap_or(u32::MAX);
        if best
            .as_ref()
            .map(|(best, _)| metric < *best)
            .unwrap_or(true)
        {
            best = Some((
                metric,
                Uplink {
                    interface: interface.to_string(),
                    gateway: parse_gateway(fields[2]),
                },
            ));
        }
    }

    best.map(|(_, uplink)| uplink)
}

fn parse_gateway(hex: &str) -> Option<Ipv4Addr> {
    let raw = u32::from_str_radix(hex, 16).ok()?;
    let address = Ipv4Addr::from(raw.to_le_bytes());
    (!address.is_unspecified()).then_some(address)
}

fn install_route(uplink: &Uplink) -> Result<(), DirectError> {
    let _ = Command::new("ip")
        .args([
            "rule",
            "del",
            "fwmark",
            FWMARK,
            "lookup",
            ROUTE_TABLE,
            "pref",
            RULE_PREF,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let status = Command::new("ip")
        .args([
            "rule",
            "add",
            "fwmark",
            FWMARK,
            "lookup",
            ROUTE_TABLE,
            "pref",
            RULE_PREF,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| DirectError::Route(error.to_string()))?;
    if !status.success() {
        return Err(DirectError::Route("ip rule add failed".to_string()));
    }

    let mut route = Command::new("ip");
    route.args(["route", "replace", "default"]);
    match uplink.gateway {
        Some(gateway) => {
            route.args([
                "via",
                &gateway.to_string(),
                "dev",
                &uplink.interface,
                "onlink",
            ]);
        }
        None => {
            route.args(["dev", &uplink.interface]);
        }
    }
    route.args(["table", ROUTE_TABLE]);

    let output = route
        .output()
        .map_err(|error| DirectError::Route(error.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(DirectError::Route(stderr.trim().to_string()));
    }

    Ok(())
}

fn nft_script(relative: &str, interface: &str) -> String {
    let level = relative.split('/').count();
    format!(
        "table ip {NFT_TABLE} {{\n\
         \x20 chain output {{\n\
         \x20   type route hook output priority mangle; policy accept;\n\
         \x20   socket cgroupv2 level {level} \"{relative}\" meta mark set {MARK}\n\
         \x20 }}\n\
         \x20 chain postrouting {{\n\
         \x20   type nat hook postrouting priority srcnat; policy accept;\n\
         \x20   meta mark {MARK} oifname \"{interface}\" masquerade\n\
         \x20 }}\n\
         }}\n"
    )
}

fn install_nft(relative: &str, interface: &str) -> Result<(), DirectError> {
    // Removing a stale table first keeps `nft -f` idempotent.
    let _ = Command::new("nft")
        .args(["delete", "table", "ip", NFT_TABLE])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| DirectError::Nft(error.to_string()))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(nft_script(relative, interface).as_bytes())
            .map_err(|error| DirectError::Nft(error.to_string()))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|error| DirectError::Nft(error.to_string()))?;
    if !output.status.success() {
        return Err(DirectError::Nft(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }

    Ok(())
}

/// Best-effort teardown. Order matters: the nftables table references the
/// cgroup ID and must be gone before the cgroup disappears.
fn cleanup(relative: &str) {
    let _ = Command::new("nft")
        .args(["delete", "table", "ip", NFT_TABLE])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let _ = Command::new("ip")
        .args([
            "rule",
            "del",
            "fwmark",
            FWMARK,
            "lookup",
            ROUTE_TABLE,
            "pref",
            RULE_PREF,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let _ = Command::new("ip")
        .args(["route", "flush", "table", ROUTE_TABLE])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let cgroup = cgroup_path(relative);
    release_processes(&cgroup);
    let _ = fs::remove_dir(&cgroup);
}

/// Moves every process out of the direct cgroup so it can be removed.
fn release_processes(cgroup: &Path) {
    let Ok(pids) = fs::read_to_string(cgroup.join("cgroup.procs")) else {
        return;
    };
    for pid in pids.split_whitespace() {
        let _ = fs::write(Path::new(CGROUP_ROOT).join("cgroup.procs"), pid);
    }
}

fn move_matching_processes(apps: &[String], cgroup: &Path) {
    let processes = scan_processes();
    if processes.is_empty() {
        return;
    }

    let own_pid = std::process::id();
    let roots: Vec<u32> = processes
        .iter()
        .filter(|process| process.pid != own_pid && process.matches(apps))
        .map(|process| process.pid)
        .collect();
    if roots.is_empty() {
        return;
    }

    for pid in with_descendants(&processes, &roots) {
        let _ = fs::write(cgroup.join("cgroup.procs"), pid.to_string());
    }
}

struct Process {
    pid: u32,
    parent: u32,
    executable: Option<String>,
}

impl Process {
    fn matches(&self, apps: &[String]) -> bool {
        self.executable
            .as_deref()
            .map(|executable| apps.iter().any(|app| app == executable))
            .unwrap_or(false)
    }
}

fn scan_processes() -> Vec<Process> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };

    let mut processes = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };

        let Some(parent) = fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|stat| parse_parent(&stat))
        else {
            continue;
        };

        processes.push(Process {
            pid,
            parent,
            executable: executable_name(pid),
        });
    }
    processes
}

/// Executable name of a process.
///
/// `exe` is the exact answer but requires ptrace access to processes of other
/// users, which the worker does not have (no `CAP_SYS_PTRACE`). `cmdline` and
/// `comm` are world-readable, so they cover the common case.
fn executable_name(pid: u32) -> Option<String> {
    if let Ok(exe) = fs::read_link(format!("/proc/{pid}/exe")) {
        if let Some(name) = exe.file_name() {
            return Some(name.to_string_lossy().to_string());
        }
    }

    if let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) {
        if let Some(first) = cmdline.split(|byte| *byte == 0).next() {
            if let Ok(first) = std::str::from_utf8(first) {
                if let Some(name) = Path::new(first).file_name() {
                    let name = name.to_string_lossy().to_string();
                    if !name.is_empty() {
                        return Some(name);
                    }
                }
            }
        }
    }

    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let comm = comm.trim_end();
    (!comm.is_empty()).then(|| comm.to_string())
}

/// Extracts the parent PID from `/proc/<pid>/stat`, whose second field is the
/// command name in parentheses and may contain spaces.
fn parse_parent(stat: &str) -> Option<u32> {
    let rest = stat.rsplit_once(')')?.1;
    let mut fields = rest.split_whitespace();
    fields.next()?; // state
    fields.next()?.parse().ok()
}

/// Adds every descendant of `roots`. Browsers and game launchers spawn helpers
/// with different executable names; they must follow their parent.
fn with_descendants(processes: &[Process], roots: &[u32]) -> Vec<u32> {
    let mut result: Vec<u32> = roots.to_vec();
    let mut index = 0;

    while index < result.len() {
        let parent = result[index];
        for process in processes {
            if process.parent == parent && !result.contains(&process.pid) {
                result.push(process.pid);
            }
        }
        index += 1;
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_non_tunnel_default_route() {
        // Iface Destination Gateway Flags RefCnt Use Metric Mask
        let routes = "Iface\tDestination\tGateway\t\tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                      nmv2ray0\t00000000\t00000000\t0001\t0\t0\t1\t00000000\t0\t0\t0\n\
                      wlp3s0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                      wlp3s0\t0000A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n";

        assert_eq!(
            parse_uplink(routes),
            Some(Uplink {
                interface: "wlp3s0".to_string(),
                gateway: Some(Ipv4Addr::new(192, 168, 0, 1)),
            })
        );
    }

    #[test]
    fn point_to_point_uplink_has_no_gateway() {
        let routes = "Iface\tDestination\tGateway\t\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                      ppp0\t00000000\t00000000\t0003\t0\t0\t100\t00000000\n";

        assert_eq!(
            parse_uplink(routes),
            Some(Uplink {
                interface: "ppp0".to_string(),
                gateway: None,
            })
        );
    }

    #[test]
    fn no_uplink_when_only_the_tunnel_has_a_default_route() {
        let routes = "Iface\tDestination\tGateway\t\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                      tun0\t00000000\t00000000\t0001\t0\t0\t1\t00000000\n";
        assert_eq!(parse_uplink(routes), None);
    }

    #[test]
    fn reads_the_unified_cgroup_path() {
        let content = "0::/system.slice/nm-v2ray-apps-abc.service\n";
        assert_eq!(
            parse_own_cgroup(content),
            Some("system.slice/nm-v2ray-apps-abc.service".to_string())
        );
        assert_eq!(parse_own_cgroup("0::/\n"), None);
        assert_eq!(parse_own_cgroup(""), None);
    }

    #[test]
    fn nft_script_marks_and_masquerades_the_direct_cgroup() {
        let relative = "system.slice/nm-v2ray-apps-abc.service/direct";
        let script = nft_script(relative, "wlp3s0");
        assert!(script.contains("table ip nmv2ray_apps"));
        assert!(script.contains("type route hook output priority mangle"));
        assert!(script.contains(&format!("socket cgroupv2 level 3 \"{relative}\"")));
        assert!(script.contains("meta mark set 0x6e6d"));
        assert!(script.contains("type nat hook postrouting priority srcnat"));
        assert!(script.contains("meta mark 0x6e6d oifname \"wlp3s0\" masquerade"));
        // The mark is set without a mask; masks are only valid in matches.
        assert!(!script.contains("0x6e6d/0xffff"));
    }

    #[test]
    fn parses_parent_from_stat_with_spaces_in_comm() {
        let stat = "1234 (my app (x)) S 567 1234 1234 0 -1 4194304 0 0 0";
        assert_eq!(parse_parent(stat), Some(567));
        assert_eq!(parse_parent("garbage"), None);
    }

    #[test]
    fn descendants_follow_the_process_tree() {
        let process = |pid, parent| Process {
            pid,
            parent,
            executable: None,
        };
        let processes = vec![
            process(10, 1),
            process(11, 10),
            process(12, 11),
            process(13, 1),
            process(14, 13),
        ];

        let mut result = with_descendants(&processes, &[10]);
        result.sort_unstable();
        assert_eq!(result, vec![10, 11, 12]);
    }

    #[test]
    fn normalizes_app_names() {
        assert_eq!(
            normalize(&[
                "firefox".to_string(),
                " firefox ".to_string(),
                "/usr/bin/steam".to_string(),
                String::new(),
                "telegram-desktop".to_string(),
            ]),
            vec!["firefox".to_string(), "telegram-desktop".to_string()]
        );
    }
}
