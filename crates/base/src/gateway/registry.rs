use anyhow::Result;
use horon_agent_time::{Duration, Timestamp};
use sha2::{Digest, Sha256};

use crate::storage;
use horon_agent_gateway_types::{PairedDevice, PairingCode};

// ---------------------------------------------------------------------------
// Device registry (persisted to ~/.horon/devices.json)
// ---------------------------------------------------------------------------

/// Wrong codes a pending pairing code survives.
const MAX_MISSES: u8 = 10;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct DeviceRegistry {
    pub devices: Vec<PairedDevice>,
    #[serde(default)]
    pub pending_codes: Vec<PairingCode>,
}

impl DeviceRegistry {
    /// Load from ~/.horon/devices.json
    pub fn load() -> Self {
        let path = match storage::horon_agent_dir() {
            Ok(d) => d.join("devices.json"),
            Err(_) => return Self::default(),
        };
        if !path.exists() {
            return Self::default();
        }
        storage::read_json(&path).unwrap_or_else(|error| {
            crate::logging::error(&format!("Gateway: cannot read the paired devices: {error:#}"));
            Self::default()
        })
    }

    /// Save to ~/.horon/devices.json, which only its owner may read: a pending
    /// code in it pairs a device.
    pub fn save(&self) -> Result<()> {
        let path = storage::horon_agent_dir()?.join("devices.json");
        storage::write_json_secret(&path, self)
    }

    /// Generate a 6-digit pairing code, valid for 5 minutes
    pub fn generate_pairing_code(&mut self) -> String {
        use rand::Rng;
        let code: String = format!("{:06}", rand::rng().random_range(0..1_000_000u32));
        let now = Timestamp::now();
        let expires = now + Duration::minutes(5);

        // Clean up expired codes, compared as the RFC3339 text the previous
        // implementation wrote and compared.
        let now_str = now.to_rfc3339();
        self.pending_codes.retain(|c| c.expires_at > now_str);

        self.pending_codes.push(PairingCode {
            code: code.clone(),
            created_at: now.to_rfc3339(),
            expires_at: expires.to_rfc3339(),
            misses: 0,
        });

        let _ = self.save();
        code
    }

    /// Validate a pairing code and consume it. Returns true if valid.
    ///
    /// A pending code also ends after [`MAX_MISSES`] wrong ones.
    pub fn validate_code(&mut self, code: &str) -> bool {
        let now = Timestamp::now().to_rfc3339();
        if let Some(idx) = self
            .pending_codes
            .iter()
            .position(|c| c.code == code && c.expires_at > now)
        {
            self.pending_codes.remove(idx);
            let _ = self.save();
            true
        } else if self.pending_codes.is_empty() {
            false
        } else {
            for pending in &mut self.pending_codes {
                pending.misses = pending.misses.saturating_add(1);
            }
            self.pending_codes.retain(|pending| pending.misses < MAX_MISSES);
            if let Err(error) = self.save() {
                crate::logging::error(&format!("Gateway: cannot record a wrong pairing code: {error:#}"));
            }
            false
        }
    }

    /// Register a new paired device. Returns the auth token.
    pub fn pair_device(&mut self, device_id: String, device_name: String, apns_token: Option<String>) -> String {
        use rand::Rng;
        // Generate a random auth token
        let token_bytes: [u8; 32] = rand::rng().random();
        let token = hex::encode(token_bytes);

        // Store hash of token, not the token itself
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        let token_hash = format!("sha256:{}", hex::encode(hasher.finalize()));

        let now = Timestamp::now().to_rfc3339();

        // Remove existing device with same ID (re-pairing)
        self.devices.retain(|d| d.id != device_id);

        self.devices.push(PairedDevice {
            id: device_id,
            name: device_name,
            apns_token,
            token_hash,
            paired_at: now.clone(),
            last_seen: now,
        });

        let _ = self.save();
        token
    }

    /// Validate an auth token. Returns the device if valid.
    pub fn validate_token(&self, token: &str) -> Option<&PairedDevice> {
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        let token_hash = format!("sha256:{}", hex::encode(hasher.finalize()));

        self.devices.iter().find(|d| d.token_hash == token_hash)
    }

    /// Update last_seen for a device
    pub fn touch_device(&mut self, token: &str) {
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        let token_hash = format!("sha256:{}", hex::encode(hasher.finalize()));
        let now = Timestamp::now().to_rfc3339();

        if let Some(device) = self.devices.iter_mut().find(|d| d.token_hash == token_hash) {
            device.last_seen = now;
            let _ = self.save();
        }
    }
}
