use crate::ServerState;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use tokio::net::UdpSocket;
use tokio::sync::watch;

pub const DISCOVERY_PORT: u16 = 45845;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanPeer {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub ip: String,
    pub ftp_port: u16,
    pub http_port: u16,
    pub auth_required: bool,
    pub version: String,
    #[serde(default)]
    pub last_seen_ts: i64,
}

#[derive(Debug, Clone, Default)]
pub struct PeerRegistry {
    peers: Arc<RwLock<HashMap<String, LanPeer>>>,
}

impl PeerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&self, mut peer: LanPeer) {
        peer.last_seen_ts = Utc::now().timestamp();
        if let Ok(mut guard) = self.peers.write() {
            guard.insert(peer.device_id.clone(), peer);
        }
    }

    pub fn list_active(&self) -> Vec<LanPeer> {
        let now = Utc::now().timestamp();
        if let Ok(mut guard) = self.peers.write() {
            guard.retain(|_, p| now - p.last_seen_ts <= 15);
            let mut list: Vec<LanPeer> = guard.values().cloned().collect();
            list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            list
        } else {
            Vec::new()
        }
    }
}

pub fn current_platform() -> &'static str {
    #[cfg(target_os = "android")]
    {
        "Android"
    }
    #[cfg(target_os = "windows")]
    {
        "Windows"
    }
    #[cfg(target_os = "linux")]
    {
        "Linux"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS"
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "windows",
        target_os = "linux",
        target_os = "macos"
    )))]
    {
        "Unknown"
    }
}

/// Broadcasts this Lanvault server on UDP LAN while the server is running.
pub async fn run_beacon_broadcaster(
    state: Arc<ServerState>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let Ok(socket) = UdpSocket::bind("0.0.0.0:0").await else {
        return;
    };
    let _ = socket.set_broadcast(true);
    let broadcast_addr: SocketAddr = ([255, 255, 255, 255], DISCOVERY_PORT).into();

    loop {
        let cfg = state.config();
        let ip = crate::net::primary_lan_ip().to_string();
        let beacon = LanPeer {
            device_id: cfg.device_id.clone(),
            name: cfg.device_name.clone(),
            platform: current_platform().to_string(),
            ip,
            ftp_port: cfg.ftp_port,
            http_port: cfg.http_port,
            auth_required: cfg.auth.requires_auth(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            last_seen_ts: Utc::now().timestamp(),
        };
        if let Ok(bytes) = serde_json::to_vec(&beacon) {
            let _ = socket.send_to(&bytes, broadcast_addr).await;
        }

        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => {}
        }
    }
}

/// Listens for nearby Lanvault servers on the LAN.
pub async fn run_peer_listener(
    registry: PeerRegistry,
    local_device_id: String,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    // Try binding to DISCOVERY_PORT; ignore failure gracefully if another app/instance holds it.
    let socket = match UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT)).await {
        Ok(s) => s,
        Err(_) => return,
    };

    let mut buf = [0u8; 4096];
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            res = socket.recv_from(&mut buf) => {
                if let Ok((len, src)) = res {
                    if let Ok(mut peer) = serde_json::from_slice::<LanPeer>(&buf[..len]) {
                        if peer.device_id == local_device_id {
                            continue;
                        }
                        // Trust observed source IP if beacon reported loopback
                        if peer.ip == "127.0.0.1" || peer.ip.is_empty() {
                            peer.ip = src.ip().to_string();
                        }
                        registry.upsert(peer);
                    }
                }
            }
        }
    }
}
