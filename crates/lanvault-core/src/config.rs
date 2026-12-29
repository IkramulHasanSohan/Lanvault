use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SharedFolder {
    pub id: String,
    /// Display name / virtual root mount name (e.g. "Photos", "Documents")
    pub name: String,
    /// Absolute local filesystem path
    pub path: PathBuf,
    /// Whether clients may list and download files from this folder
    pub can_read: bool,
    /// Whether clients may upload, create folders, rename, or delete inside this folder
    pub can_write: bool,
    /// Quick toggle to enable/disable sharing without deleting the entry
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl SharedFolder {
    pub fn new(name: impl Into<String>, path: PathBuf, can_read: bool, can_write: bool) -> Self {
        let raw_name = name.into();
        let clean_name = sanitize_mount_name(&raw_name);
        Self {
            id: Uuid::new_v4().to_string(),
            name: clean_name,
            path,
            can_read,
            can_write,
            enabled: true,
        }
    }
}

pub fn sanitize_mount_name(input: &str) -> String {
    let trimmed = input.trim();
    let cleaned: String = trimmed
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            _ => c,
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "Shared".to_string()
    } else {
        cleaned
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthConfig {
    /// When true, anonymous access is allowed (no password needed).
    pub allow_anonymous: bool,
    pub username: String,
    pub password: String,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            allow_anonymous: true,
            username: "lanvault".to_string(),
            password: String::new(),
        }
    }
}

impl AuthConfig {
    pub fn requires_auth(&self) -> bool {
        !self.allow_anonymous
    }

    pub fn verify(&self, user: &str, pass: &str) -> bool {
        if self.allow_anonymous {
            return true;
        }
        user == self.username && pass == self.password
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub device_id: String,
    pub device_name: String,
    pub ftp_port: u16,
    pub http_port: u16,
    #[serde(default)]
    pub auto_start: bool,
    pub auth: AuthConfig,
    pub shares: Vec<SharedFolder>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let host = default_device_name();
        Self {
            device_id: Uuid::new_v4().to_string(),
            device_name: host,
            ftp_port: 2121,
            http_port: 8080,
            auto_start: false,
            auth: AuthConfig::default(),
            shares: Vec::new(),
        }
    }
}

pub fn default_device_name() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        if !name.trim().is_empty() {
            return format!("Lanvault ({})", name.trim());
        }
    }
    if let Ok(name) = std::env::var("HOSTNAME") {
        if !name.trim().is_empty() {
            return format!("Lanvault ({})", name.trim());
        }
    }
    if let Ok(content) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            return format!("Lanvault ({})", trimmed);
        }
    }
    #[cfg(target_os = "android")]
    {
        "Lanvault (Android)".to_string()
    }
    #[cfg(not(target_os = "android"))]
    {
        "Lanvault Device".to_string()
    }
}

impl AppConfig {
    pub fn default_config_path() -> PathBuf {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("Lanvault").join("config.json")
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let data = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read config from {}", path.display()))?;
        let mut cfg: AppConfig = serde_json::from_str(&data)
            .with_context(|| format!("Failed to parse config JSON at {}", path.display()))?;
        if cfg.device_id.is_empty() {
            cfg.device_id = Uuid::new_v4().to_string();
        }
        Ok(cfg)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create config dir {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)
            .with_context(|| format!("Failed to write config to {}", path.display()))?;
        Ok(())
    }

    /// Ensure share names are unique when adding a new share.
    pub fn add_share(&mut self, mut share: SharedFolder) -> SharedFolder {
        share.name = sanitize_mount_name(&share.name);
        let base = share.name.clone();
        let mut idx = 2usize;
        while self
            .shares
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&share.name))
        {
            share.name = format!("{}_{}", base, idx);
            idx += 1;
        }
        self.shares.push(share.clone());
        share
    }

    pub fn remove_share(&mut self, id: &str) -> bool {
        let before = self.shares.len();
        self.shares.retain(|s| s.id != id);
        self.shares.len() != before
    }
}
