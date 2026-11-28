//! Server selection for "Smart Connect" (specification section 4).
//!
//! The preferred server wins when its latency does not exceed `K` times the
//! latency of the fastest available server:
//!
//! ```text
//! P_preferred <= K * P_min
//! ```

use std::fmt;

/// Default allowed latency factor over the fastest server.
pub const DEFAULT_K: f64 = 2.0;

/// A single measurement of a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// Stable server identifier inside a subscription.
    pub id: String,
    /// Median latency in milliseconds, `None` when the server is unreachable.
    pub latency_ms: Option<u32>,
}

impl Probe {
    pub fn reachable(id: impl Into<String>, latency_ms: u32) -> Self {
        Self {
            id: id.into(),
            // A sub-millisecond measurement must not turn the `K * P_min`
            // comparison into `0`, so clamp it to 1 ms.
            latency_ms: Some(latency_ms.max(1)),
        }
    }

    pub fn unreachable(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            latency_ms: None,
        }
    }

    pub fn is_available(&self) -> bool {
        self.latency_ms.is_some()
    }
}

/// Why the given server was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The preferred server was available and within the allowed factor.
    Preferred,
    /// The fastest available server was chosen.
    Fastest,
    /// A preferred server was configured but not available (or too slow).
    PreferredNotChosen,
    /// No preferred server was configured.
    PreferredNotSet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub id: String,
    pub latency_ms: u32,
    pub reason: Reason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SelectError {
    #[error("no available servers")]
    NoAvailableServers,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preferred => "preferred",
            Self::Fastest => "fastest",
            Self::PreferredNotChosen => "fastest (preferred not eligible)",
            Self::PreferredNotSet => "fastest (no preferred server)",
        }
    }
}

impl fmt::Display for Selection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({} ms, {})",
            self.id,
            self.latency_ms,
            self.reason.as_str()
        )
    }
}

/// Picks a server according to section 4.1 of the specification.
///
/// Unavailable servers are ignored. Ties are resolved in favour of the
/// preferred server, then by input order (stable).
pub fn select(preferred: Option<&str>, probes: &[Probe], k: f64) -> Result<Selection, SelectError> {
    let mut fastest: Option<&Probe> = None;

    for probe in probes.iter().filter(|p| p.is_available()) {
        match fastest {
            None => fastest = Some(probe),
            Some(current) => {
                let current_latency = current.latency_ms.unwrap_or(u32::MAX);
                let probe_latency = probe.latency_ms.unwrap_or(u32::MAX);
                let wins = probe_latency < current_latency
                    || (probe_latency == current_latency && preferred == Some(probe.id.as_str()));
                if wins {
                    fastest = Some(probe);
                }
            }
        }
    }

    let fastest = fastest.ok_or(SelectError::NoAvailableServers)?;
    let min_latency = fastest.latency_ms.unwrap_or(1);

    let preferred_probe = preferred
        .and_then(|id| probes.iter().find(|probe| probe.id == id))
        .filter(|probe| probe.is_available());

    if let Some(probe) = preferred_probe {
        let latency = probe.latency_ms.unwrap_or(min_latency);
        if f64::from(latency) <= k * f64::from(min_latency) {
            return Ok(Selection {
                id: probe.id.clone(),
                latency_ms: latency,
                reason: Reason::Preferred,
            });
        }
    }

    Ok(Selection {
        id: fastest.id.clone(),
        latency_ms: min_latency,
        reason: if preferred.is_some() {
            Reason::PreferredNotChosen
        } else {
            Reason::PreferredNotSet
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(id: &str, latency: u32) -> Probe {
        Probe::reachable(id, latency)
    }

    /// Acceptance table from specification section 4.2.
    #[test]
    fn acceptance_table() {
        let probes = |min: u32, pref: Option<u32>| {
            let mut list = vec![probe("fastest", min)];
            if let Some(latency) = pref {
                list.push(probe("preferred", latency));
            }
            list
        };

        let cases: &[(u32, Option<u32>, &str)] = &[
            (25, Some(40), "preferred"),
            (25, Some(50), "preferred"),
            (25, Some(51), "fastest"),
            (25, None, "fastest"),
        ];

        for &(min, pref, expected) in cases {
            let selected = select(Some("preferred"), &probes(min, pref), DEFAULT_K)
                .expect("a server must be selected");
            assert_eq!(selected.id, expected, "min={min} preferred={pref:?}");
        }
    }

    #[test]
    fn preferred_unreachable_falls_back_to_fastest() {
        let probes = vec![probe("a", 25), Probe::unreachable("preferred")];
        let selected = select(Some("preferred"), &probes, DEFAULT_K).unwrap();
        assert_eq!(selected.id, "a");
        assert_eq!(selected.reason, Reason::PreferredNotChosen);
    }

    #[test]
    fn preferred_not_set() {
        let probes = vec![probe("a", 25), probe("b", 30)];
        let selected = select(None, &probes, DEFAULT_K).unwrap();
        assert_eq!(selected.id, "a");
        assert_eq!(selected.reason, Reason::PreferredNotSet);
    }

    #[test]
    fn no_available_servers_is_an_error() {
        let probes = vec![Probe::unreachable("a"), Probe::unreachable("b")];
        assert_eq!(
            select(Some("a"), &probes, DEFAULT_K),
            Err(SelectError::NoAvailableServers)
        );
        assert_eq!(
            select(None, &[], DEFAULT_K),
            Err(SelectError::NoAvailableServers)
        );
    }

    #[test]
    fn boundary_is_inclusive() {
        // 2.0 * 25 == 50, equality must select the preferred server.
        let probes = vec![probe("a", 25), probe("preferred", 50)];
        let selected = select(Some("preferred"), &probes, DEFAULT_K).unwrap();
        assert_eq!(selected.id, "preferred");

        let probes = vec![probe("a", 25), probe("preferred", 51)];
        let selected = select(Some("preferred"), &probes, DEFAULT_K).unwrap();
        assert_eq!(selected.id, "a");
    }

    #[test]
    fn custom_factor() {
        let probes = vec![probe("a", 10), probe("preferred", 15)];
        assert_eq!(select(Some("preferred"), &probes, 1.0).unwrap().id, "a");
        assert_eq!(
            select(Some("preferred"), &probes, 1.5).unwrap().id,
            "preferred"
        );
    }

    #[test]
    fn tie_prefers_preferred_server() {
        let probes = vec![probe("a", 30), probe("preferred", 30)];
        let selected = select(Some("preferred"), &probes, 1.0).unwrap();
        assert_eq!(selected.id, "preferred");
    }

    #[test]
    fn zero_latency_is_clamped() {
        let p = probe("a", 0);
        assert_eq!(p.latency_ms, Some(1));
    }
}
