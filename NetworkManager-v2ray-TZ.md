# Specification: NetworkManager-v2ray

**Version:** 0.1 — requirements draft

> Implementation status: stages 1–4 are implemented (see `README.md`). This
> document remains the requirements baseline and is intentionally written as a
> specification, not as a description of the current code.

## 1. Goal

Build a system VPN plugin for Linux that integrates V2Ray/Xray with
NetworkManager and the standard GNOME interface. The user must be able to manage
the connection without opening a separate application.

## 2. GNOME integration

- Quick Settings → VPN: the standard toggle for the Smart Connect profile.
- Settings → Network → VPN: profile list, connect, disconnect, edit and delete.
- Add VPN: a new V2Ray / Xray type next to WireGuard and file import.
- A GTK4 VPN profile editor.
- Connection state shown through NetworkManager.
- Do not modify GNOME Shell or GNOME Settings source code in the base version.

The standard quick menu shows a profile, not an arbitrary server list inside a
subscription. Showing the current server name and latency directly in the quick
menu is an optional extension that requires a separate feasibility check of
GNOME Shell capabilities.

## 3. Subscriptions and servers

- Support multiple subscriptions with at least 50 servers each; the target test
  volume is 100 servers.
- Add, edit, delete and manually refresh subscriptions.
- Configuration import; subscription formats and supported protocols are
  refined during implementation. Preliminary list: VMess, VLESS, Trojan,
  Shadowsocks.
- One subscription may be used by one Smart Connect profile.
- Server list in the profile editor: name, country (when known), protocol, last
  measured latency and availability.
- Search, sorting by latency, grouping by country, favourites.
- One preferred server per Smart Connect profile.
- Favourite servers may optionally be exported as separate NetworkManager
  profiles for manual connections; this is an additional feature.
- When a subscription is refreshed, keep the preferred server if its identifier
  still exists; otherwise explicitly report that the server is gone.

## 4. Smart Connect

### 4.1. Core requirement

On every connection, measure the latency of all servers in the selected
subscription, including the preferred one. Choose the preferred server when it is
available and its latency does not exceed twice the minimum latency. Otherwise
choose the available server with the minimum latency.

Notation:

- `P_min` — minimum measured latency among available servers;
- `P_preferred` — latency of the preferred server;
- `K = 2.0` — allowed exceedance factor.

Preferred-server condition: `P_preferred <= K * P_min`. Equality is included.

### 4.2. Acceptance examples

| Minimum latency | Preferred | Result |
|---:|---:|---|
| 25 ms | 40 ms | Preferred |
| 25 ms | 50 ms | Preferred |
| 25 ms | 51 ms | Fastest |
| 25 ms | Unavailable | Fastest |
| 25 ms | Not set | Fastest |
| No servers available | Unavailable | Connection error |

### 4.3. Measurements and behaviour

- Perform a fresh check on every connection attempt; never substitute
  previously stored results.
- The preferred metric is the latency of a proxy connection health check; ICMP
  alone does not confirm that the proxy service is reachable.
- Preliminary parameters: 16–32 parallel checks, up to 2 seconds per
  measurement, 3 measurements per server, median of successful measurements.
  The exact parameters and the overall timeout are subject to testing.
- Unavailable servers are excluded from selection. On equal latencies use a
  stable order, preferring the preferred server.
- Show the connection state while checking; disconnecting cancels the
  unfinished operation.
- If the selected server fails to connect, offer a limited retry with other
  available servers; when candidates are exhausted, report an error.
- Do not switch a working server automatically just because latency changed.
- The factor 2.0 is the default; making it configurable in advanced settings is
  a proposed feature.

## 5. Editor interface

| Section | Elements |
|---|---|
| Connection | Profile name, Smart Connect mode, preferred server |
| Subscription | Subscription source, number of servers, refresh |
| Servers | Search, grouping, sorting, favourites, latency, availability |
| Advanced | Additional check and diagnostics parameters |

Provide states: loading, empty subscription, checking, connecting, connected,
disconnecting, error. Follow the standard GNOME look, light and dark themes, and
keyboard navigation.

## 6. Proposed architecture

- GNOME Shell and GNOME Settings are the stock user interface.
- NetworkManager owns the profile lifecycle and connection state.
- `nm-v2ray-service` — the VPN plugin service: connection management and server
  selection.
- A GTK4 VPN editor module — profile and subscription settings.
- V2Ray/Xray-core — the network core.
- System traffic handling, routing and DNS — a separate component whose
  compatibility must be confirmed by a prototype.

Proposed stack: C, GLib/GIO, libnm, D-Bus, GTK4, Meson, Ninja. Component names
and the exact plugin ABI are refined against the target NetworkManager and GNOME
versions.

## 7. Reliability and privacy

- Never write secrets, keys or full subscription URLs to logs.
- Use the standard NetworkManager secret storage mechanisms where applicable.
- Validate input configurations; handle network errors and malformed
  subscriptions.
- On disconnect or error, clean up resources and restore modified network
  settings.
- Verify that there are no unexpected DNS or traffic leaks; document behavioural
  limitations explicitly.
- Do not report a successful connection before the network component is
  confirmed ready.

## 8. Development stages

1. Verify compatibility of the target GNOME, NetworkManager and kernel versions.
2. Prototype the VPN type registration and the GTK4 editor.
3. Integrate the VPN lifecycle with the network core.
4. Subscription and server list management.
5. Implement Smart Connect and the algorithm tests.
6. Error handling, diagnostics, testing and packaging.

## 9. MVP acceptance criteria

- The new VPN type is visible in Add VPN.
- A created profile is visible in Network and in Quick Settings.
- Connect and disconnect work through the standard toggle.
- A subscription with 50+ servers is available in the editor with search and
  preferred-server selection.
- Every new connection triggers a check of all servers.
- All selection examples from section 4.2 pass automated tests.
- All servers being unavailable is reported correctly as an error.
- Cancelling a connection and disconnecting leave no stray processes or modified
  network settings.

## 10. Open questions

- The Linux distribution, GNOME and NetworkManager versions were initially
  unknown (resolved in practice: Arch Linux, GNOME 51, NetworkManager 1.58).
- The exact subscription format and the required protocol set are not confirmed.
- A network core must be chosen and system traffic handling verified.
- An additional GNOME Shell extension is not part of the mandatory MVP.
- Measurement, retry and packaging parameters are proposals, not user-approved
  decisions.

This document describes requirements and design decisions, not confirmed
functionality of a finished plugin.
