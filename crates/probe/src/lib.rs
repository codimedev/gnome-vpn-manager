//! Latency probing.
//!
//! A TCP connect (optionally followed by a TLS handshake) to the server
//! endpoint is the first approximation of "is the proxy actually reachable".
//! ICMP alone is not enough: it does not prove that the proxy service is
//! reachable. A full handshake against the proxy protocol is the follow-up
//! step.
//!
//! Stage 1 is synchronous on purpose: no async runtime, no root, testable
//! against a local `TcpListener`.

use std::collections::VecDeque;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};

use nm_v2ray_core::median;

#[derive(Debug, Clone)]
pub struct ProbeConfig {
    /// Number of measurements per server (median is used).
    pub attempts: u8,
    /// Timeout of a single measurement.
    pub timeout: Duration,
    /// Bind measurement sockets to this interface. Needed when the tunnel is up:
    /// otherwise every connect is answered by the local TUN stack in ~1 ms.
    /// Requires CAP_NET_RAW.
    pub interface: Option<String>,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        Self {
            attempts: 3,
            timeout: Duration::from_secs(2),
            interface: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Stable server identifier.
    pub id: String,
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    pub id: String,
    /// Median latency in milliseconds, `None` when every attempt failed.
    pub latency_ms: Option<u32>,
}

/// Measures one server: `attempts` connects, median of successful ones.
pub fn probe_target(target: &Target, config: &ProbeConfig) -> ProbeResult {
    let mut samples = Vec::with_capacity(usize::from(config.attempts));
    for _ in 0..config.attempts.max(1) {
        if let Some(latency) = measure_once(
            &target.host,
            target.port,
            config.timeout,
            config.interface.as_deref(),
        ) {
            samples.push(latency);
        }
    }
    ProbeResult {
        id: target.id.clone(),
        latency_ms: median(&samples),
    }
}

/// Measures all targets with a bounded number of worker threads.
///
/// Results are returned in the input order, so the selection algorithm stays
/// deterministic.
pub fn probe_all(targets: &[Target], parallelism: usize, config: &ProbeConfig) -> Vec<ProbeResult> {
    if targets.is_empty() {
        return Vec::new();
    }

    let workers = parallelism.clamp(1, targets.len());
    let queue = Arc::new(Mutex::new(VecDeque::from_iter(0..targets.len())));
    let slots: Arc<Vec<Mutex<Option<ProbeResult>>>> =
        Arc::new((0..targets.len()).map(|_| Mutex::new(None)).collect());
    let next = Arc::new(AtomicUsize::new(0));

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let queue = Arc::clone(&queue);
            let slots = Arc::clone(&slots);
            let next = Arc::clone(&next);
            scope.spawn(move || loop {
                let index = queue.lock().unwrap().pop_front();
                let Some(index) = index else { break };
                let result = probe_target(&targets[index], config);
                *slots[index].lock().unwrap() = Some(result);
                next.fetch_add(1, Ordering::Relaxed);
            });
        }
    });

    slots
        .iter()
        .map(|slot| slot.lock().unwrap().take())
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

fn measure_once(host: &str, port: u16, timeout: Duration, interface: Option<&str>) -> Option<u32> {
    let addresses: Vec<SocketAddr> = (host, port).to_socket_addrs().ok()?.collect();
    if addresses.is_empty() {
        return None;
    }

    for address in addresses {
        let started = Instant::now();
        let connected = match interface {
            Some(device) => connect_via_device(address, device, timeout),
            None => TcpStream::connect_timeout(&address, timeout).is_ok(),
        };

        if connected {
            // Sub-millisecond connects must not become 0 ms: the selection
            // rule multiplies the minimum latency by K.
            let elapsed = started.elapsed().as_millis().max(1);
            return Some(elapsed.min(u128::from(u32::MAX)) as u32);
        }
    }
    None
}

/// Connects through a specific interface, bypassing the VPN default route.
fn connect_via_device(address: SocketAddr, device: &str, timeout: Duration) -> bool {
    let domain = if address.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };

    let Ok(socket) = Socket::new(domain, Type::STREAM, Some(Protocol::TCP)) else {
        return false;
    };

    if socket.bind_device(Some(device.as_bytes())).is_err() {
        return false;
    }

    socket.connect_timeout(&address.into(), timeout).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn listener() -> (TcpListener, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    #[test]
    fn measures_open_port() {
        let (listener, port) = listener();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(3) {
                drop(stream);
            }
        });

        let target = Target {
            id: "local".into(),
            host: "127.0.0.1".into(),
            port,
        };
        let config = ProbeConfig {
            attempts: 3,
            timeout: Duration::from_millis(500),
            interface: None,
        };
        let result = probe_target(&target, &config);
        assert_eq!(result.id, "local");
        assert!(result.latency_ms.is_some());
    }

    #[test]
    fn closed_port_is_unavailable() {
        let (listener, port) = listener();
        drop(listener);

        let target = Target {
            id: "closed".into(),
            host: "127.0.0.1".into(),
            port,
        };
        let config = ProbeConfig {
            attempts: 1,
            timeout: Duration::from_millis(200),
            interface: None,
        };
        assert_eq!(probe_target(&target, &config).latency_ms, None);
    }

    #[test]
    fn probe_all_keeps_input_order() {
        let targets = vec![
            Target {
                id: "a".into(),
                host: "127.0.0.1".into(),
                port: 1,
            },
            Target {
                id: "b".into(),
                host: "127.0.0.1".into(),
                port: 2,
            },
        ];
        let config = ProbeConfig {
            attempts: 1,
            timeout: Duration::from_millis(50),
            interface: None,
        };
        let results = probe_all(&targets, 2, &config);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].id, "a");
        assert_eq!(results[1].id, "b");
    }
}
