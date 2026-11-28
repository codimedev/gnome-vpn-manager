//! `nm-v2rayctl` — debugging CLI.
//!
//! Examples:
//!
//! ```text
//! nm-v2rayctl select --preferred tokyo tokyo=40 fast=25
//! nm-v2rayctl select fast=25 slow=80
//! nm-v2rayctl probe example.com:443 1.1.1.1:443
//! ```

use nm_v2ray_core::{
    parse_link, select, xray_config_with_routing, Probe, RoutingOptions, TunOptions, DEFAULT_K,
};
use nm_v2ray_probe::{probe_all, ProbeConfig, Target};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("select") => cmd_select(&args[1..]),
        Some("probe") => cmd_probe(&args[1..]),
        Some("config") => cmd_config(&args[1..]),
        Some("-h" | "--help" | "help") | None => {
            print_usage();
            0
        }
        Some(other) => {
            eprintln!("unknown command: {other}");
            print_usage();
            2
        }
    };
    std::process::exit(code);
}

fn print_usage() {
    println!("usage:");
    println!("  nm-v2rayctl select [--preferred ID] [--k FACTOR] ID=MS...");
    println!("  nm-v2rayctl probe HOST:PORT...");
    println!("  nm-v2rayctl config [--test] [--geoip CODES] <link>");
}

fn cmd_select(args: &[String]) -> i32 {
    let mut preferred: Option<String> = None;
    let mut k = DEFAULT_K;
    let mut probes = Vec::new();

    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--preferred" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("--preferred requires a value");
                    return 2;
                };
                preferred = Some(value.clone());
            }
            "--k" => {
                index += 1;
                let Some(value) = args.get(index).and_then(|v| v.parse::<f64>().ok()) else {
                    eprintln!("--k requires a number");
                    return 2;
                };
                k = value;
            }
            token => match token.split_once('=') {
                Some((id, "down" | "-" | "x")) => probes.push(Probe::unreachable(id)),
                Some((id, latency)) => match latency.parse::<u32>() {
                    Ok(latency) => probes.push(Probe::reachable(id, latency)),
                    Err(_) => {
                        eprintln!("invalid latency for {id}: {latency}");
                        return 2;
                    }
                },
                None => {
                    eprintln!("expected ID=LATENCY, got {token}");
                    return 2;
                }
            },
        }
        index += 1;
    }

    match select(preferred.as_deref(), &probes, k) {
        Ok(selection) => {
            println!("{}", selection.id);
            eprintln!("chosen: {selection}");
            0
        }
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

fn cmd_config(args: &[String]) -> i32 {
    let mut test = false;
    let mut geoip: Option<String> = None;
    let mut link = None;

    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--test" => test = true,
            "--geoip" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    eprintln!("--geoip requires a comma-separated country list");
                    return 2;
                };
                geoip = Some(value.clone());
            }
            other => link = Some(other.to_string()),
        }
        index += 1;
    }

    let Some(link) = link else {
        eprintln!("config requires a server link");
        return 2;
    };

    let Some(parsed) = parse_link(&link) else {
        eprintln!("cannot parse the link");
        return 2;
    };

    let routing = RoutingOptions::parse(geoip.as_deref().unwrap_or_default());
    let config = match xray_config_with_routing(&parsed, &TunOptions::default(), &routing) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("cannot build the config: {error}");
            return 1;
        }
    };

    match serde_json::to_string_pretty(&config) {
        Ok(json) => println!("{json}"),
        Err(error) => {
            eprintln!("cannot serialize the config: {error}");
            return 1;
        }
    }

    if !test {
        return 0;
    }

    let path = std::env::temp_dir().join("nm-v2ray-config-test.json");
    if let Err(error) = std::fs::write(&path, serde_json::to_vec(&config).unwrap_or_default()) {
        eprintln!("cannot write {}: {error}", path.display());
        return 1;
    }

    let status = std::process::Command::new("xray")
        .args(["run", "-test", "-config"])
        .arg(&path)
        .status();
    let _ = std::fs::remove_file(&path);

    match status {
        Ok(status) if status.success() => {
            eprintln!("xray accepted the config");
            0
        }
        Ok(status) => {
            eprintln!("xray rejected the config: {status}");
            1
        }
        Err(error) => {
            eprintln!("cannot run xray: {error}");
            1
        }
    }
}

fn cmd_probe(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("probe requires at least one HOST:PORT");
        return 2;
    }

    let mut targets = Vec::new();
    for arg in args {
        let Some((host, port)) = arg.rsplit_once(':') else {
            eprintln!("expected HOST:PORT, got {arg}");
            return 2;
        };
        let Ok(port) = port.parse::<u16>() else {
            eprintln!("invalid port in {arg}");
            return 2;
        };
        targets.push(Target {
            id: arg.clone(),
            host: host.to_string(),
            port,
        });
    }

    let config = ProbeConfig::default();
    let results = probe_all(&targets, 16, &config);
    let mut failed = false;
    for result in results {
        match result.latency_ms {
            Some(latency) => println!("{} {:>5} ms", result.id, latency),
            None => {
                failed = true;
                println!("{} unreachable", result.id);
            }
        }
    }
    i32::from(failed)
}
