//! Shared control logic behind the `/remote` command and `horon-agent pair`.
//!
//! The WebSocket gateway already speaks the full session protocol, so making a
//! session reachable from another machine is only ever three questions: is the
//! gateway enabled, what address should the other machine dial, and which
//! devices are allowed in. This module answers those in one place so the TUI
//! and the CLI cannot drift apart.

use anyhow::Result;

use super::{DeviceRegistry, resolve_connect_host};

/// Parsed `/remote` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteCommand {
    /// Activate or manage the subscription-backed HoronAgent Cloud host.
    Cloud,
    /// Show gateway state, dial address, and paired devices.
    Status,
    /// Enable the gateway in config.
    On,
    /// Disable the gateway in config.
    Off,
    /// Mint a pairing code for a new device.
    Pair,
    /// Remove a paired device by id or name.
    Revoke(String),
    /// Usage text.
    Help,
}

/// Parse a `/remote` command line.
///
/// Returns `None` when the input is not `/remote` at all, so the caller can
/// fall through to other commands. Returns `Err` for a malformed `/remote`.
pub fn parse_remote_command(input: &str) -> Option<Result<RemoteCommand, String>> {
    let trimmed = input.trim();
    let rest = trimmed
        .strip_prefix("/remote")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))?;

    let mut parts = rest.split_whitespace();
    let Some(sub) = parts.next() else {
        return Some(Ok(RemoteCommand::Cloud));
    };

    let command = match sub.to_ascii_lowercase().as_str() {
        "cloud" | "setup" => RemoteCommand::Cloud,
        "status" | "local" => RemoteCommand::Status,
        "on" | "enable" => RemoteCommand::On,
        "off" | "disable" => RemoteCommand::Off,
        "pair" => RemoteCommand::Pair,
        "help" => RemoteCommand::Help,
        "revoke" | "unpair" => {
            let target = parts.clone().collect::<Vec<_>>().join(" ");
            if target.trim().is_empty() {
                return Some(Err("Usage: /remote revoke <device-id-or-name>".to_string()));
            }
            RemoteCommand::Revoke(target.trim().to_string())
        }
        other => {
            return Some(Err(format!(
                "Unknown /remote subcommand: {other}\nUsage: /remote [cloud|status|on|off|pair|revoke <device>]"
            )));
        }
    };

    // Only `revoke` takes an argument.
    if !matches!(command, RemoteCommand::Revoke(_)) && parts.next().is_some() {
        return Some(Err(format!(
            "/remote {sub} takes no arguments\nUsage: /remote [cloud|status|on|off|pair|revoke <device>]"
        )));
    }

    Some(Ok(command))
}

/// A device that has been paired with this gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSummary {
    pub id: String,
    pub name: String,
    pub paired_at: String,
    pub last_seen: String,
}

/// Everything `/remote status` needs to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteStatus {
    pub enabled: bool,
    pub port: u16,
    pub bind_addr: String,
    /// Address a remote client should dial.
    pub connect_host: String,
    /// True when we could not work out a reachable name for this machine.
    pub host_unknown: bool,
    pub devices: Vec<DeviceSummary>,
}

impl RemoteStatus {
    /// Gather current gateway state.
    pub fn load() -> Self {
        let config = crate::config::config().gateway.clone();
        Self::from_parts(config.enabled, config.port, &config.bind_addr, DeviceRegistry::load())
    }

    fn from_parts(enabled: bool, port: u16, bind_addr: &str, registry: DeviceRegistry) -> Self {
        let connect_host = resolve_connect_host(bind_addr);
        Self {
            enabled,
            port,
            bind_addr: bind_addr.to_string(),
            host_unknown: connect_host == super::UNKNOWN_CONNECT_HOST,
            connect_host,
            devices: registry
                .devices
                .into_iter()
                .map(|d| DeviceSummary {
                    id: d.id,
                    name: d.name,
                    paired_at: d.paired_at,
                    last_seen: d.last_seen,
                })
                .collect(),
        }
    }

    /// `host:port` a remote client should dial.
    pub fn dial_address(&self) -> String {
        format!("{}:{}", self.connect_host, self.port)
    }

    /// Render status as markdown for the TUI transcript.
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("**Remote access**\n\n");

        if self.enabled {
            out.push_str(&format!(
                "- Gateway: **on**, listening on `{}:{}`\n",
                self.bind_addr, self.port
            ));
            out.push_str(&format!("- Dial from another machine: `{}`\n", self.dial_address()));
        } else {
            out.push_str("- Gateway: **off**\n");
        }

        if self.devices.is_empty() {
            out.push_str("- Paired devices: none\n");
        } else {
            out.push_str(&format!("- Paired devices: {}\n", self.devices.len()));
            for device in &self.devices {
                out.push_str(&format!(
                    "  - `{}` ({}), last seen {}\n",
                    device.name, device.id, device.last_seen
                ));
            }
        }

        out.push('\n');
        if !self.enabled {
            out.push_str("Run `/remote on` to enable, then `/remote pair` to add a device.\n");
        } else if self.devices.is_empty() {
            out.push_str("Run `/remote pair` to authorize a device.\n");
        }

        if self.enabled && self.host_unknown {
            out.push_str(
                "\nCould not determine a reachable address for this machine. \
                 Set `HORON_AGENT_GATEWAY_HOST` to a hostname or IP the other machine can reach.\n",
            );
        }

        if self.enabled && is_wildcard_bind(&self.bind_addr) {
            out.push_str(
                "\nThe gateway accepts connections from any address that can reach this port. \
                 Keep it on a trusted network such as Tailscale rather than the public internet.\n",
            );
        }

        out
    }
}

/// Whether a bind address accepts connections on every interface.
pub fn is_wildcard_bind(bind_addr: &str) -> bool {
    bind_addr == "0.0.0.0" || bind_addr == "::"
}

/// Outcome of toggling the gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToggleOutcome {
    /// Config changed; the server must restart to pick it up.
    Changed { enabled: bool },
    /// Config already had the requested value.
    Unchanged { enabled: bool },
}

/// Enable or disable the gateway, persisting to the config file.
///
/// Returns whether anything actually changed, because the gateway listener is
/// bound at server startup and a no-op change should not tell the user to
/// restart for nothing.
pub fn set_gateway_enabled(enabled: bool) -> Result<ToggleOutcome> {
    if crate::config::Config::load().gateway.enabled == enabled {
        return Ok(ToggleOutcome::Unchanged { enabled });
    }
    crate::config::Managed::current().keep("gateway.enabled", true)?;
    let mut config = crate::config::Config::load_for_update()?;
    config.gateway.enabled = enabled;
    config.save()?;
    crate::logging::info(&format!(
        "gateway: {} via /remote",
        if enabled { "enabled" } else { "disabled" }
    ));
    Ok(ToggleOutcome::Changed { enabled })
}

/// Remove a paired device by id or exact name.
///
/// Returns the removed device names, or an empty vec when nothing matched.
pub fn revoke_device(target: &str) -> Result<Vec<String>> {
    let mut registry = DeviceRegistry::load();
    let mut removed = Vec::new();
    registry.devices.retain(|device| {
        let matches = device.id == target || device.name == target;
        if matches {
            removed.push(device.name.clone());
        }
        !matches
    });
    if !removed.is_empty() {
        registry.save()?;
        crate::logging::info(&format!("gateway: revoked device(s) {}", removed.join(", ")));
    }
    Ok(removed)
}

/// A freshly minted pairing code and how a client should use it.
#[derive(Debug, Clone)]
pub struct PairingInvite {
    pub code: String,
    pub dial_address: String,
    pub uri: String,
    pub gateway_enabled: bool,
}

impl PairingInvite {
    /// Code formatted as `123 456` for reading aloud.
    pub fn spaced_code(&self) -> String {
        if self.code.len() == 6 {
            format!("{} {}", &self.code[..3], &self.code[3..])
        } else {
            self.code.clone()
        }
    }
}

/// Mint a pairing code valid for five minutes.
pub fn create_pairing_invite() -> Result<PairingInvite> {
    let status = RemoteStatus::load();
    let mut registry = DeviceRegistry::load();
    let code = registry.generate_pairing_code();
    registry.save()?;

    Ok(PairingInvite {
        uri: format!(
            "horon-agent://pair?host={}&port={}&code={}",
            status.connect_host, status.port, code
        ),
        dial_address: status.dial_address(),
        gateway_enabled: status.enabled,
        code,
    })
}
