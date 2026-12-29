pub mod client;
pub mod config;
pub mod discovery;
pub mod ftp;
pub mod net;
pub mod vfs;
pub mod web;

use crate::config::AppConfig;
use crate::discovery::{LanPeer, PeerRegistry};
use crate::vfs::VirtualFs;
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::watch;

const MAX_LOG_ENTRIES: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatus {
    pub running: bool,
    pub device_name: String,
    pub ftp_port: u16,
    pub http_port: u16,
    pub lan_ips: Vec<String>,
    pub primary_ip: String,
    pub ftp_url: String,
    pub http_url: String,
    pub active_connections: usize,
    pub share_count: usize,
    pub auth_required: bool,
    pub version: String,
}

pub struct ServerState {
    config: RwLock<AppConfig>,
    config_path: Option<PathBuf>,
    logs: Mutex<VecDeque<String>>,
    active_connections: AtomicUsize,
}

impl ServerState {
    pub fn new(config: AppConfig, config_path: Option<PathBuf>) -> Self {
        Self {
            config: RwLock::new(config),
            config_path,
            logs: Mutex::new(VecDeque::with_capacity(MAX_LOG_ENTRIES)),
            active_connections: AtomicUsize::new(0),
        }
    }

    pub fn config(&self) -> AppConfig {
        self.config.read().unwrap().clone()
    }

    pub fn update_config<F: FnOnce(&mut AppConfig)>(&self, f: F) -> anyhow::Result<AppConfig> {
        let updated = {
            let mut guard = self.config.write().unwrap();
            f(&mut guard);
            guard.clone()
        };
        if let Some(ref p) = self.config_path {
            updated.save_to(p)?;
        }
        Ok(updated)
    }

    pub fn vfs(&self) -> VirtualFs {
        let cfg = self.config();
        VirtualFs::new(cfg.shares)
    }

    pub fn log(&self, msg: impl Into<String>) {
        let ts = Local::now().format("%H:%M:%S");
        let entry = format!("[{}] {}", ts, msg.into());
        if let Ok(mut logs) = self.logs.lock() {
            if logs.len() >= MAX_LOG_ENTRIES {
                logs.pop_front();
            }
            logs.push_back(entry);
        }
    }

    pub fn recent_logs(&self) -> Vec<String> {
        self.logs
            .lock()
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear_logs(&self) {
        if let Ok(mut l) = self.logs.lock() {
            l.clear();
        }
    }

    pub fn inc_connections(&self) {
        self.active_connections.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dec_connections(&self) {
        self.active_connections.fetch_sub(1, Ordering::Relaxed);
    }

    pub fn active_connections(&self) -> usize {
        self.active_connections.load(Ordering::Relaxed)
    }
}

pub struct LanvaultRuntime {
    pub state: Arc<ServerState>,
    pub peers: PeerRegistry,
    shutdown_tx: Mutex<Option<watch::Sender<bool>>>,
    peer_shutdown_tx: Mutex<Option<watch::Sender<bool>>>,
}

impl LanvaultRuntime {
    pub fn new(config: AppConfig, config_path: Option<PathBuf>) -> Self {
        Self {
            state: Arc::new(ServerState::new(config, config_path)),
            peers: PeerRegistry::new(),
            shutdown_tx: Mutex::new(None),
            peer_shutdown_tx: Mutex::new(None),
        }
    }

    pub fn is_running(&self) -> bool {
        self.shutdown_tx
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    pub fn status(&self) -> ServerStatus {
        let cfg = self.state.config();
        let ips: Vec<String> = net::detect_lan_ips()
            .into_iter()
            .map(|ip| ip.to_string())
            .collect();
        let primary_ip = ips.first().cloned().unwrap_or_else(|| "127.0.0.1".to_string());
        ServerStatus {
            running: self.is_running(),
            device_name: cfg.device_name,
            ftp_port: cfg.ftp_port,
            http_port: cfg.http_port,
            ftp_url: format!("ftp://{}:{}", primary_ip, cfg.ftp_port),
            http_url: format!("http://{}:{}", primary_ip, cfg.http_port),
            lan_ips: ips,
            primary_ip,
            active_connections: self.state.active_connections(),
            share_count: cfg.shares.iter().filter(|s| s.enabled).count(),
            auth_required: cfg.auth.requires_auth(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    pub fn start_discovery(&self, handle: &tokio::runtime::Handle) {
        let mut guard = self.peer_shutdown_tx.lock().unwrap();
        if guard.is_some() {
            return;
        }
        let (tx, rx) = watch::channel(false);
        *guard = Some(tx);
        let peers = self.peers.clone();
        let device_id = self.state.config().device_id;
        handle.spawn(async move {
            discovery::run_peer_listener(peers, device_id, rx).await;
        });
    }

    pub fn discovered_peers(&self) -> Vec<LanPeer> {
        self.peers.list_active()
    }

    pub fn start_servers(&self, handle: &tokio::runtime::Handle) -> anyhow::Result<()> {
        let mut guard = self.shutdown_tx.lock().unwrap();
        if guard.is_some() {
            return Ok(());
        }

        let cfg = self.state.config();
        let (tx, rx) = watch::channel(false);
        *guard = Some(tx);

        let ftp_state = Arc::clone(&self.state);
        let ftp_port = cfg.ftp_port;
        let ftp_rx = rx.clone();
        handle.spawn(async move {
            if let Err(e) = ftp::run_ftp_server(Arc::clone(&ftp_state), ftp_port, ftp_rx).await {
                ftp_state.log(format!("FTP server error: {}", e));
            }
        });

        let http_state = Arc::clone(&self.state);
        let http_port = cfg.http_port;
        let http_rx = rx.clone();
        handle.spawn(async move {
            if let Err(e) = web::run_http_server(Arc::clone(&http_state), http_port, http_rx).await {
                http_state.log(format!("HTTP WebUI server error: {}", e));
            }
        });

        let beacon_state = Arc::clone(&self.state);
        let beacon_rx = rx;
        handle.spawn(async move {
            discovery::run_beacon_broadcaster(beacon_state, beacon_rx).await;
        });

        Ok(())
    }

    pub fn stop_servers(&self) {
        let mut guard = self.shutdown_tx.lock().unwrap();
        if let Some(tx) = guard.take() {
            let _ = tx.send(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{RemoteClient, RemoteTarget};
    use crate::config::SharedFolder;

    #[tokio::test]
    async fn test_end_to_end_ftp_and_http_servers() {
        let tmp = std::env::temp_dir().join(format!("lanvault_e2e_{}", uuid::Uuid::new_v4()));
        let rw_dir = tmp.join("shared_rw");
        let ro_dir = tmp.join("shared_ro");
        std::fs::create_dir_all(&rw_dir).unwrap();
        std::fs::create_dir_all(&ro_dir).unwrap();
        std::fs::write(ro_dir.join("readme.txt"), b"hello lanvault").unwrap();

        let mut cfg = AppConfig::default();
        cfg.ftp_port = 12121;
        cfg.http_port = 18080;
        cfg.add_share(SharedFolder::new("SharedRW", rw_dir.clone(), true, true));
        cfg.add_share(SharedFolder::new("SharedRO", ro_dir.clone(), true, false));

        let runtime = LanvaultRuntime::new(cfg, None);
        runtime.start_servers(&tokio::runtime::Handle::current()).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;

        let client = RemoteClient::new();

        // 1. Test HTTP API + WebUI
        let http_target = RemoteTarget::lanvault_http("127.0.0.1", 18080);
        let info = client.fetch_info(&http_target).await.unwrap();
        assert_eq!(info.ftp_port, 12121);

        let root_list = client.list_dir(&http_target, "/").await.unwrap();
        assert_eq!(root_list.entries.len(), 2);

        // Upload into RW folder via HTTP
        let local_upload = tmp.join("upload.txt");
        std::fs::write(&local_upload, b"uploaded via http").unwrap();
        client
            .upload_file(&http_target, "/SharedRW", &local_upload)
            .await
            .unwrap();
        assert!(rw_dir.join("upload.txt").exists());

        // Upload into RO folder must fail
        assert!(client
            .upload_file(&http_target, "/SharedRO", &local_upload)
            .await
            .is_err());

        // 2. Test FTP Server via Native Rust FTP Client
        let ftp_target = RemoteTarget::ftp("127.0.0.1", 12121);
        let ftp_root = client.list_dir(&ftp_target, "/").await.unwrap();
        assert_eq!(ftp_root.entries.len(), 2);

        // Download from RO over FTP
        let dl_dest = tmp.join("downloaded_ftp.txt");
        let n = client
            .download_file(&ftp_target, "/SharedRO/readme.txt", &dl_dest)
            .await
            .unwrap();
        assert_eq!(n, 14);
        assert_eq!(std::fs::read(&dl_dest).unwrap(), b"hello lanvault");

        // Upload to RW over FTP
        let ftp_src = tmp.join("ftp_up.txt");
        std::fs::write(&ftp_src, b"uploaded via ftp").unwrap();
        client
            .upload_file(&ftp_target, "/SharedRW", &ftp_src)
            .await
            .unwrap();
        assert_eq!(std::fs::read(rw_dir.join("ftp_up.txt")).unwrap(), b"uploaded via ftp");

        // Upload to RO over FTP must fail (permission denied)
        assert!(client
            .upload_file(&ftp_target, "/SharedRO", &ftp_src)
            .await
            .is_err());

        runtime.stop_servers();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
