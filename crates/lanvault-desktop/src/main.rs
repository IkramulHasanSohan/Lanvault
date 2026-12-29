#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use lanvault_core::client::{RemoteClient, RemoteProtocol, RemoteTarget};
use lanvault_core::config::{AppConfig, SharedFolder};
use lanvault_core::vfs::{FileEntry, VirtualFs};
use lanvault_core::LanvaultRuntime;
use qrcode::QrCode;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_REPO: &str = "IkramulHasanSohan/Lanvault";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Server,
    FileManager,
    Settings,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BrowserSource {
    LocalShares,
    Remote(RemoteTarget),
}

#[derive(Default)]
struct AsyncResultState {
    busy: bool,
    status_msg: Option<String>,
    error_msg: Option<String>,
    entries: Vec<FileEntry>,
    can_write: bool,
    current_path: String,
    latest_release: Option<(String, String)>,
}

struct LanvaultApp {
    rt: tokio::runtime::Runtime,
    runtime: Arc<LanvaultRuntime>,
    tab: ActiveTab,

    // Folder add draft
    new_folder_name: String,
    new_folder_path: String,
    new_folder_read: bool,
    new_folder_write: bool,

    // Settings draft
    draft_device_name: String,
    draft_ftp_port: String,
    draft_http_port: String,
    draft_allow_anon: bool,
    draft_username: String,
    draft_password: String,
    draft_auto_start: bool,

    // File manager state
    source: BrowserSource,
    remote_host: String,
    remote_port: String,
    remote_protocol: RemoteProtocol,
    remote_user: String,
    remote_pass: String,
    search_filter: String,
    new_dir_name: String,
    rename_target: Option<FileEntry>,
    rename_input: String,

    // Async shared state
    fm_state: Arc<Mutex<AsyncResultState>>,
    client: Arc<RemoteClient>,

    // QR texture cache
    qr_url_cached: String,
    qr_texture: Option<egui::TextureHandle>,
}

impl LanvaultApp {
    fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Failed to create Tokio runtime");

        let config_path = AppConfig::default_config_path();
        let cfg = AppConfig::load_from(&config_path).unwrap_or_default();

        let draft_device_name = cfg.device_name.clone();
        let draft_ftp_port = cfg.ftp_port.to_string();
        let draft_http_port = cfg.http_port.to_string();
        let draft_allow_anon = cfg.auth.allow_anonymous;
        let draft_username = cfg.auth.username.clone();
        let draft_password = cfg.auth.password.clone();
        let draft_auto_start = cfg.auto_start;

        let runtime = Arc::new(LanvaultRuntime::new(cfg, Some(config_path)));
        runtime.start_discovery(rt.handle());

        if draft_auto_start {
            let _ = runtime.start_servers(rt.handle());
        }

        let mut app = Self {
            rt,
            runtime,
            tab: ActiveTab::Server,
            new_folder_name: String::new(),
            new_folder_path: String::new(),
            new_folder_read: true,
            new_folder_write: true,
            draft_device_name,
            draft_ftp_port,
            draft_http_port,
            draft_allow_anon,
            draft_username,
            draft_password,
            draft_auto_start,
            source: BrowserSource::LocalShares,
            remote_host: "192.168.1.100".to_string(),
            remote_port: "8080".to_string(),
            remote_protocol: RemoteProtocol::LanvaultHttp,
            remote_user: String::new(),
            remote_pass: String::new(),
            search_filter: String::new(),
            new_dir_name: String::new(),
            rename_target: None,
            rename_input: String::new(),
            fm_state: Arc::new(Mutex::new(AsyncResultState {
                current_path: "/".to_string(),
                ..Default::default()
            })),
            client: Arc::new(RemoteClient::new()),
            qr_url_cached: String::new(),
            qr_texture: None,
        };

        app.refresh_directory("/");
        app
    }

    fn ensure_qr_texture(&mut self, ctx: &egui::Context, url: &str) {
        if self.qr_url_cached == url && self.qr_texture.is_some() {
            return;
        }
        self.qr_url_cached = url.to_string();
        if let Ok(code) = QrCode::new(url.as_bytes()) {
            let width = code.width();
            let scale = 5usize;
            let border = 2usize;
            let img_dim = (width + border * 2) * scale;
            let mut pixels = vec![egui::Color32::WHITE; img_dim * img_dim];

            for y in 0..width {
                for x in 0..width {
                    if code[(x, y)] == qrcode::Color::Dark {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                let px = (x + border) * scale + sx;
                                let py = (y + border) * scale + sy;
                                pixels[py * img_dim + px] = egui::Color32::BLACK;
                            }
                        }
                    }
                }
            }

            let image = egui::ColorImage {
                size: [img_dim, img_dim],
                pixels,
            };
            self.qr_texture =
                Some(ctx.load_texture("lanvault_qr", image, egui::TextureOptions::NEAREST));
        }
    }

    fn refresh_directory(&mut self, path: &str) {
        let norm = VirtualFs::normalize_virtual_path("/", path);
        match self.source.clone() {
            BrowserSource::LocalShares => {
                let vfs = self.runtime.state.vfs();
                let mut st = self.fm_state.lock().unwrap();
                st.current_path = norm.clone();
                st.error_msg = None;
                match vfs.list_dir(&norm) {
                    Ok((entries, _can_r, can_w)) => {
                        st.entries = entries;
                        st.can_write = can_w;
                    }
                    Err(e) => {
                        st.entries.clear();
                        st.can_write = false;
                        st.error_msg = Some(e.to_string());
                    }
                }
            }
            BrowserSource::Remote(target) => {
                let fm_state = Arc::clone(&self.fm_state);
                let client = Arc::clone(&self.client);
                {
                    let mut st = fm_state.lock().unwrap();
                    st.busy = true;
                    st.error_msg = None;
                    st.current_path = norm.clone();
                }
                self.rt.spawn(async move {
                    let res = client.list_dir(&target, &norm).await;
                    let mut st = fm_state.lock().unwrap();
                    st.busy = false;
                    match res {
                        Ok(list) => {
                            st.entries = list.entries;
                            st.can_write = list.can_write;
                            st.status_msg = Some(format!("Loaded {} item(s)", st.entries.len()));
                        }
                        Err(e) => {
                            st.entries.clear();
                            st.error_msg = Some(e.to_string());
                        }
                    }
                });
            }
        }
    }

    fn check_for_updates(&mut self) {
        let fm_state = Arc::clone(&self.fm_state);
        {
            let mut st = fm_state.lock().unwrap();
            st.status_msg = Some("Checking GitHub Releases for updates...".to_string());
        }
        self.rt.spawn(async move {
            let url = format!("https://api.github.com/repos/{}/releases/latest", GITHUB_REPO);
            let http = reqwest::Client::builder()
                .user_agent(format!("Lanvault/{}", APP_VERSION))
                .build();
            if let Ok(http) = http {
                match http.get(&url).send().await {
                    Ok(resp) if resp.status().is_success() => {
                        if let Ok(json) = resp.json::<serde_json::Value>().await {
                            let tag = json["tag_name"].as_str().unwrap_or("").to_string();
                            let html_url = json["html_url"].as_str().unwrap_or("").to_string();
                            let mut st = fm_state.lock().unwrap();
                            if !tag.is_empty() {
                                st.latest_release = Some((tag.clone(), html_url));
                                st.status_msg = Some(format!("Latest release on GitHub: {}", tag));
                            }
                        }
                    }
                    Ok(resp) => {
                        let mut st = fm_state.lock().unwrap();
                        st.status_msg = Some(format!(
                            "No published releases found yet (HTTP {}).",
                            resp.status()
                        ));
                    }
                    Err(e) => {
                        let mut st = fm_state.lock().unwrap();
                        st.error_msg = Some(format!("Update check failed: {}", e));
                    }
                }
            }
        });
    }

    fn ui_server_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let status = self.runtime.status();
        self.ensure_qr_texture(ctx, &status.http_url);

        // Top server control card
        egui::Frame::group(ui.style())
            .inner_margin(14.0)
            .rounding(10.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        let (badge_text, badge_color) = if status.running {
                            ("RUNNING", egui::Color32::from_rgb(34, 197, 94))
                        } else {
                            ("STOPPED", egui::Color32::from_rgb(239, 68, 68))
                        };
                        ui.horizontal(|ui| {
                            ui.heading(&status.device_name);
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new(badge_text)
                                    .strong()
                                    .color(badge_color),
                            );
                        });

                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if status.running {
                                if ui
                                    .add(
                                        egui::Button::new("Stop Server")
                                            .fill(egui::Color32::from_rgb(185, 28, 28)),
                                    )
                                    .clicked()
                                {
                                    self.runtime.stop_servers();
                                }
                            } else if ui
                                .add(
                                    egui::Button::new("Start FTP & WebUI Server")
                                        .fill(egui::Color32::from_rgb(37, 99, 235)),
                                )
                                .clicked()
                            {
                                if let Err(e) = self.runtime.start_servers(self.rt.handle()) {
                                    self.runtime.state.log(format!("Start failed: {}", e));
                                }
                            }

                            if ui.button("Open WebUI in Browser").clicked() {
                                let _ = open::that(&status.http_url);
                            }
                        });

                        ui.add_space(10.0);
                        egui::Grid::new("server_urls_grid")
                            .num_columns(3)
                            .spacing([10.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new("FTP Server:").strong());
                                ui.monospace(&status.ftp_url);
                                if ui.button("Copy").clicked() {
                                    ctx.copy_text(status.ftp_url.clone());
                                }
                                ui.end_row();

                                ui.label(egui::RichText::new("Browser WebUI:").strong());
                                ui.monospace(&status.http_url);
                                if ui.button("Copy").clicked() {
                                    ctx.copy_text(status.http_url.clone());
                                }
                                ui.end_row();

                                ui.label(egui::RichText::new("Active FTP Clients:").strong());
                                ui.label(format!(
                                    "{}  •  Allocated Folders: {}  •  Auth: {}",
                                    status.active_connections,
                                    status.share_count,
                                    if status.auth_required {
                                        "Password Protected"
                                    } else {
                                        "Open on LAN"
                                    }
                                ));
                                ui.end_row();
                            });
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(tex) = &self.qr_texture {
                            ui.vertical_centered(|ui| {
                                ui.image((tex.id(), egui::vec2(115.0, 115.0)));
                                ui.label(
                                    egui::RichText::new("Scan for WebUI")
                                        .small()
                                        .weak(),
                                );
                            });
                        }
                    });
                });
            });

        ui.add_space(12.0);

        // Allocated Folders Section
        ui.heading("Allocated Folders & Permissions");
        ui.label(
            egui::RichText::new(
                "Only folders added below are exposed over FTP and the LAN WebUI. Toggle Read / Write per folder.",
            )
            .weak(),
        );
        ui.add_space(6.0);

        // Add folder bar
        egui::Frame::group(ui.style())
            .inner_margin(10.0)
            .rounding(8.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Browse Folder...").clicked() {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            if self.new_folder_name.trim().is_empty() {
                                self.new_folder_name = folder
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| "Shared".to_string());
                            }
                            self.new_folder_path = folder.to_string_lossy().to_string();
                        }
                    }
                    ui.label("Alias:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_folder_name)
                            .desired_width(120.0)
                            .hint_text("e.g. Photos"),
                    );
                    ui.label("Path:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_folder_path)
                            .desired_width(240.0)
                            .hint_text("Folder path"),
                    );
                    ui.checkbox(&mut self.new_folder_read, "Read");
                    ui.checkbox(&mut self.new_folder_write, "Write");
                    if ui
                        .add(
                            egui::Button::new("+ Allocate Folder")
                                .fill(egui::Color32::from_rgb(37, 99, 235)),
                        )
                        .clicked()
                    {
                        let p = PathBuf::from(self.new_folder_path.trim());
                        if p.exists() && p.is_dir() {
                            let name = if self.new_folder_name.trim().is_empty() {
                                p.file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| "Shared".to_string())
                            } else {
                                self.new_folder_name.trim().to_string()
                            };
                            let share = SharedFolder::new(
                                name,
                                p,
                                self.new_folder_read,
                                self.new_folder_write,
                            );
                            let _ = self.runtime.state.update_config(|c| {
                                c.add_share(share);
                            });
                            self.new_folder_name.clear();
                            self.new_folder_path.clear();
                            if matches!(self.source, BrowserSource::LocalShares) {
                                self.refresh_directory("/");
                            }
                        } else {
                            self.runtime.state.log(
                                "Selected path does not exist or is not a directory".to_string(),
                            );
                        }
                    }
                });
            });

        ui.add_space(8.0);

        let cfg = self.runtime.state.config();
        let mut to_remove: Option<String> = None;
        let mut toggle_changes: Vec<(String, bool, bool, bool)> = Vec::new();

        egui::ScrollArea::vertical()
            .id_salt("shares_scroll")
            .max_height(210.0)
            .show(ui, |ui| {
                if cfg.shares.is_empty() {
                    ui.label(
                        egui::RichText::new(
                            "No folders allocated yet. Click 'Browse Folder...' above to share a folder.",
                        )
                        .italics()
                        .weak(),
                    );
                } else {
                    for share in &cfg.shares {
                        let mut enabled = share.enabled;
                        let mut can_read = share.can_read;
                        let mut can_write = share.can_write;

                        egui::Frame::group(ui.style())
                            .inner_margin(8.0)
                            .rounding(6.0)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut enabled, "");
                                    ui.label(egui::RichText::new(format!("/{}", share.name)).strong());
                                    ui.label(
                                        egui::RichText::new(share.path.to_string_lossy())
                                            .small()
                                            .weak(),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.button("Remove").clicked() {
                                                to_remove = Some(share.id.clone());
                                            }
                                            ui.checkbox(&mut can_write, "Write");
                                            ui.checkbox(&mut can_read, "Read");
                                        },
                                    );
                                });
                            });

                        if enabled != share.enabled
                            || can_read != share.can_read
                            || can_write != share.can_write
                        {
                            toggle_changes.push((share.id.clone(), enabled, can_read, can_write));
                        }
                    }
                }
            });

        if let Some(id) = to_remove {
            let _ = self.runtime.state.update_config(|c| {
                c.remove_share(&id);
            });
            if matches!(self.source, BrowserSource::LocalShares) {
                self.refresh_directory("/");
            }
        }
        if !toggle_changes.is_empty() {
            let _ = self.runtime.state.update_config(|c| {
                for (id, en, r, w) in toggle_changes {
                    if let Some(s) = c.shares.iter_mut().find(|s| s.id == id) {
                        s.enabled = en;
                        s.can_read = r;
                        s.can_write = w;
                    }
                }
            });
        }

        ui.add_space(10.0);

        // Activity log
        ui.horizontal(|ui| {
            ui.heading("Activity Log");
            if ui.button("Clear").clicked() {
                self.runtime.state.clear_logs();
            }
        });
        egui::Frame::group(ui.style())
            .inner_margin(8.0)
            .rounding(6.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("activity_log_scroll")
                    .max_height(130.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let logs = self.runtime.state.recent_logs();
                        if logs.is_empty() {
                            ui.label(egui::RichText::new("No activity yet.").weak());
                        } else {
                            for line in logs {
                                ui.monospace(line);
                            }
                        }
                    });
            });
    }

    fn ui_file_manager_tab(&mut self, ui: &mut egui::Ui) {
        let peers = self.runtime.discovered_peers();

        // Top connection / source bar
        egui::Frame::group(ui.style())
            .inner_margin(10.0)
            .rounding(8.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let is_local = matches!(self.source, BrowserSource::LocalShares);
                    if ui.selectable_label(is_local, "This Device (Local Shares)").clicked() {
                        self.source = BrowserSource::LocalShares;
                        self.refresh_directory("/");
                    }

                    for peer in &peers {
                        let label = format!("{} ({})", peer.name, peer.ip);
                        let selected = matches!(
                            &self.source,
                            BrowserSource::Remote(t) if t.host == peer.ip && t.port == peer.http_port
                        );
                        if ui.selectable_label(selected, label).clicked() {
                            let mut target = RemoteTarget::lanvault_http(&peer.ip, peer.http_port);
                            target.username = self.remote_user.clone();
                            target.password = self.remote_pass.clone();
                            self.remote_host = peer.ip.clone();
                            self.remote_port = peer.http_port.to_string();
                            self.remote_protocol = RemoteProtocol::LanvaultHttp;
                            self.source = BrowserSource::Remote(target);
                            self.refresh_directory("/");
                        }
                    }
                });

                ui.separator();

                // Manual LAN Connect (HTTP or FTP)
                ui.horizontal_wrapped(|ui| {
                    ui.label("Connect LAN Server:");
                    egui::ComboBox::from_id_salt("proto_select")
                        .selected_text(match self.remote_protocol {
                            RemoteProtocol::LanvaultHttp => "Lanvault HTTP",
                            RemoteProtocol::Ftp => "FTP",
                        })
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(
                                    &mut self.remote_protocol,
                                    RemoteProtocol::LanvaultHttp,
                                    "Lanvault HTTP",
                                )
                                .clicked()
                            {
                                self.remote_port = "8080".to_string();
                            }
                            if ui
                                .selectable_value(
                                    &mut self.remote_protocol,
                                    RemoteProtocol::Ftp,
                                    "FTP",
                                )
                                .clicked()
                            {
                                self.remote_port = "2121".to_string();
                            }
                        });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.remote_host)
                            .desired_width(130.0)
                            .hint_text("IP / Host"),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.remote_port)
                            .desired_width(55.0)
                            .hint_text("Port"),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.remote_user)
                            .desired_width(90.0)
                            .hint_text("User (opt)"),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.remote_pass)
                            .password(true)
                            .desired_width(90.0)
                            .hint_text("Pass (opt)"),
                    );
                    if ui
                        .add(
                            egui::Button::new("Connect")
                                .fill(egui::Color32::from_rgb(37, 99, 235)),
                        )
                        .clicked()
                    {
                        let port = self.remote_port.parse::<u16>().unwrap_or(8080);
                        let target = RemoteTarget {
                            host: self.remote_host.trim().to_string(),
                            port,
                            protocol: self.remote_protocol.clone(),
                            username: self.remote_user.clone(),
                            password: self.remote_pass.clone(),
                        };
                        self.source = BrowserSource::Remote(target);
                        self.refresh_directory("/");
                    }
                });
            });

        ui.add_space(8.0);

        let (current_path, can_write, busy, entries, status_msg, error_msg) = {
            let st = self.fm_state.lock().unwrap();
            (
                st.current_path.clone(),
                st.can_write,
                st.busy,
                st.entries.clone(),
                st.status_msg.clone(),
                st.error_msg.clone(),
            )
        };

        // Toolbar: Up, Refresh, Breadcrumb, Search, Upload, New Folder
        let mut next_nav: Option<String> = None;
        let mut do_refresh = false;
        let mut do_upload = false;
        let mut do_mkdir = false;

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(current_path != "/", egui::Button::new("Up"))
                .clicked()
            {
                next_nav = Some(VirtualFs::normalize_virtual_path(&current_path, ".."));
            }
            if ui.button("Refresh").clicked() {
                do_refresh = true;
            }
            ui.label(egui::RichText::new(&current_path).strong().monospace());
            ui.separator();
            ui.add(
                egui::TextEdit::singleline(&mut self.search_filter)
                    .desired_width(140.0)
                    .hint_text("Filter..."),
            );
            ui.add_enabled_ui(can_write && !busy, |ui| {
                if ui
                    .add(
                        egui::Button::new("Upload File...")
                            .fill(egui::Color32::from_rgb(37, 99, 235)),
                    )
                    .clicked()
                {
                    do_upload = true;
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_dir_name)
                        .desired_width(120.0)
                        .hint_text("New folder name"),
                );
                if ui.button("+ Folder").clicked() && !self.new_dir_name.trim().is_empty() {
                    do_mkdir = true;
                }
            });
            if busy {
                ui.spinner();
            }
        });

        if let Some(err) = error_msg {
            ui.colored_label(egui::Color32::from_rgb(239, 68, 68), format!("Error: {}", err));
        } else if let Some(msg) = status_msg {
            ui.label(egui::RichText::new(msg).small().weak());
        }

        // Rename inline bar if active
        if let Some(target_entry) = self.rename_target.clone() {
            ui.horizontal(|ui| {
                ui.label(format!("Rename '{}' to:", target_entry.name));
                ui.text_edit_singleline(&mut self.rename_input);
                if ui.button("Save").clicked() && !self.rename_input.trim().is_empty() {
                    let parent = target_entry
                        .path
                        .rsplit_once('/')
                        .map(|(p, _)| if p.is_empty() { "/" } else { p })
                        .unwrap_or("/");
                    let new_path = if parent == "/" {
                        format!("/{}", self.rename_input.trim())
                    } else {
                        format!("{}/{}", parent, self.rename_input.trim())
                    };
                    self.perform_rename(&target_entry.path, &new_path);
                    self.rename_target = None;
                }
                if ui.button("Cancel").clicked() {
                    self.rename_target = None;
                }
            });
        }

        ui.add_space(6.0);

        // File list table
        let mut download_req: Option<FileEntry> = None;
        let mut delete_req: Option<FileEntry> = None;
        let filter_lower = self.search_filter.trim().to_lowercase();

        egui::Frame::group(ui.style())
            .inner_margin(8.0)
            .rounding(8.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("fm_table_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let filtered: Vec<&FileEntry> = entries
                            .iter()
                            .filter(|e| {
                                filter_lower.is_empty()
                                    || e.name.to_lowercase().contains(&filter_lower)
                            })
                            .collect();

                        if filtered.is_empty() {
                            ui.label(egui::RichText::new("No files in this directory.").weak());
                        } else {
                            egui::Grid::new("file_manager_grid")
                                .num_columns(4)
                                .striped(true)
                                .spacing([12.0, 6.0])
                                .min_col_width(80.0)
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new("Name").strong());
                                    ui.label(egui::RichText::new("Type / Perm").strong());
                                    ui.label(egui::RichText::new("Size").strong());
                                    ui.label(egui::RichText::new("Actions").strong());
                                    ui.end_row();

                                    for entry in filtered {
                                        let icon = if entry.is_dir { "[DIR]" } else { "[FILE]" };
                                        let label = format!("{} {}", icon, entry.name);
                                        if ui.selectable_label(false, label).clicked() {
                                            if entry.is_dir {
                                                next_nav = Some(entry.path.clone());
                                            } else {
                                                download_req = Some(entry.clone());
                                            }
                                        }

                                        let perm_str = if entry.is_dir {
                                            if entry.can_write {
                                                "Folder (R/W)"
                                            } else {
                                                "Folder (RO)"
                                            }
                                        } else {
                                            &entry.mime
                                        };
                                        ui.label(egui::RichText::new(perm_str).small().weak());

                                        let size_str = if entry.is_dir {
                                            "—".to_string()
                                        } else {
                                            format_size(entry.size)
                                        };
                                        ui.label(size_str);

                                        ui.horizontal(|ui| {
                                            if entry.is_dir {
                                                if ui.small_button("Open").clicked() {
                                                    next_nav = Some(entry.path.clone());
                                                }
                                            } else if ui.small_button("Download").clicked() {
                                                download_req = Some(entry.clone());
                                            }
                                            if can_write && current_path != "/" {
                                                if ui.small_button("Rename").clicked() {
                                                    self.rename_input = entry.name.clone();
                                                    self.rename_target = Some(entry.clone());
                                                }
                                                if ui.small_button("Delete").clicked() {
                                                    delete_req = Some(entry.clone());
                                                }
                                            }
                                        });
                                        ui.end_row();
                                    }
                                });
                        }
                    });
            });

        // Handle deferred actions
        if let Some(p) = next_nav {
            self.refresh_directory(&p);
        } else if do_refresh {
            self.refresh_directory(&current_path);
        }

        if do_upload {
            if let Some(local_file) = rfd::FileDialog::new().pick_file() {
                self.perform_upload(&current_path, local_file);
            }
        }
        if do_mkdir {
            let folder_name = self.new_dir_name.trim().to_string();
            self.new_dir_name.clear();
            let target_path = if current_path == "/" {
                format!("/{}", folder_name)
            } else {
                format!("{}/{}", current_path.trim_end_matches('/'), folder_name)
            };
            self.perform_mkdir(&target_path, &current_path);
        }
        if let Some(entry) = download_req {
            if let Some(save_dest) = rfd::FileDialog::new()
                .set_file_name(&entry.name)
                .save_file()
            {
                self.perform_download(&entry.path, save_dest);
            }
        }
        if let Some(entry) = delete_req {
            self.perform_delete(&entry.path, entry.is_dir, &current_path);
        }
    }

    fn perform_upload(&mut self, current_dir: &str, local_src: PathBuf) {
        match self.source.clone() {
            BrowserSource::LocalShares => {
                let name = local_src
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "file.bin".to_string());
                let dest_vpath = if current_dir == "/" {
                    format!("/{}", name)
                } else {
                    format!("{}/{}", current_dir.trim_end_matches('/'), name)
                };
                match self.runtime.state.vfs().resolve_for_write(&dest_vpath) {
                    Ok(real_dest) => {
                        if let Err(e) = std::fs::copy(&local_src, &real_dest) {
                            self.fm_state.lock().unwrap().error_msg = Some(e.to_string());
                        } else {
                            self.fm_state.lock().unwrap().status_msg =
                                Some(format!("Copied {} into {}", name, current_dir));
                            self.refresh_directory(current_dir);
                        }
                    }
                    Err(e) => {
                        self.fm_state.lock().unwrap().error_msg = Some(e.to_string());
                    }
                }
            }
            BrowserSource::Remote(target) => {
                let fm_state = Arc::clone(&self.fm_state);
                let client = Arc::clone(&self.client);
                let dir = current_dir.to_string();
                fm_state.lock().unwrap().busy = true;
                self.rt.spawn(async move {
                    let res = client.upload_file(&target, &dir, &local_src).await;
                    let refreshed = if res.is_ok() {
                        client.list_dir(&target, &dir).await.ok()
                    } else {
                        None
                    };
                    let mut st = fm_state.lock().unwrap();
                    st.busy = false;
                    match res {
                        Ok(()) => {
                            st.status_msg = Some("Upload complete".to_string());
                            if let Some(list) = refreshed {
                                st.entries = list.entries;
                                st.can_write = list.can_write;
                            }
                        }
                        Err(e) => st.error_msg = Some(e.to_string()),
                    }
                });
            }
        }
    }

    fn perform_download(&mut self, remote_path: &str, local_dest: PathBuf) {
        match self.source.clone() {
            BrowserSource::LocalShares => {
                match self.runtime.state.vfs().resolve_for_read(remote_path) {
                    Ok(real_src) => {
                        if let Err(e) = std::fs::copy(&real_src, &local_dest) {
                            self.fm_state.lock().unwrap().error_msg = Some(e.to_string());
                        } else {
                            self.fm_state.lock().unwrap().status_msg =
                                Some(format!("Saved to {}", local_dest.display()));
                        }
                    }
                    Err(e) => self.fm_state.lock().unwrap().error_msg = Some(e.to_string()),
                }
            }
            BrowserSource::Remote(target) => {
                let fm_state = Arc::clone(&self.fm_state);
                let client = Arc::clone(&self.client);
                let rpath = remote_path.to_string();
                fm_state.lock().unwrap().busy = true;
                self.rt.spawn(async move {
                    let res = client.download_file(&target, &rpath, &local_dest).await;
                    let mut st = fm_state.lock().unwrap();
                    st.busy = false;
                    match res {
                        Ok(bytes) => {
                            st.status_msg = Some(format!(
                                "Downloaded {} to {}",
                                format_size(bytes),
                                local_dest.display()
                            ));
                        }
                        Err(e) => st.error_msg = Some(e.to_string()),
                    }
                });
            }
        }
    }

    fn perform_mkdir(&mut self, target_path: &str, current_dir: &str) {
        match self.source.clone() {
            BrowserSource::LocalShares => {
                if let Err(e) = self.runtime.state.vfs().create_dir(target_path) {
                    self.fm_state.lock().unwrap().error_msg = Some(e.to_string());
                } else {
                    self.refresh_directory(current_dir);
                }
            }
            BrowserSource::Remote(target) => {
                let fm_state = Arc::clone(&self.fm_state);
                let client = Arc::clone(&self.client);
                let tp = target_path.to_string();
                let dir = current_dir.to_string();
                fm_state.lock().unwrap().busy = true;
                self.rt.spawn(async move {
                    let res = client.mkdir(&target, &tp).await;
                    let refreshed = if res.is_ok() {
                        client.list_dir(&target, &dir).await.ok()
                    } else {
                        None
                    };
                    let mut st = fm_state.lock().unwrap();
                    st.busy = false;
                    match res {
                        Ok(()) => {
                            st.status_msg = Some("Folder created".to_string());
                            if let Some(list) = refreshed {
                                st.entries = list.entries;
                            }
                        }
                        Err(e) => st.error_msg = Some(e.to_string()),
                    }
                });
            }
        }
    }

    fn perform_rename(&mut self, from: &str, to: &str) {
        let current_dir = self.fm_state.lock().unwrap().current_path.clone();
        match self.source.clone() {
            BrowserSource::LocalShares => {
                if let Err(e) = self.runtime.state.vfs().rename(from, to) {
                    self.fm_state.lock().unwrap().error_msg = Some(e.to_string());
                } else {
                    self.refresh_directory(&current_dir);
                }
            }
            BrowserSource::Remote(target) => {
                let fm_state = Arc::clone(&self.fm_state);
                let client = Arc::clone(&self.client);
                let f = from.to_string();
                let t = to.to_string();
                fm_state.lock().unwrap().busy = true;
                self.rt.spawn(async move {
                    let res = client.rename(&target, &f, &t).await;
                    let refreshed = if res.is_ok() {
                        client.list_dir(&target, &current_dir).await.ok()
                    } else {
                        None
                    };
                    let mut st = fm_state.lock().unwrap();
                    st.busy = false;
                    match res {
                        Ok(()) => {
                            st.status_msg = Some("Renamed successfully".to_string());
                            if let Some(list) = refreshed {
                                st.entries = list.entries;
                            }
                        }
                        Err(e) => st.error_msg = Some(e.to_string()),
                    }
                });
            }
        }
    }

    fn perform_delete(&mut self, target_path: &str, is_dir: bool, current_dir: &str) {
        match self.source.clone() {
            BrowserSource::LocalShares => {
                if let Err(e) = self.runtime.state.vfs().delete(target_path) {
                    self.fm_state.lock().unwrap().error_msg = Some(e.to_string());
                } else {
                    self.refresh_directory(current_dir);
                }
            }
            BrowserSource::Remote(target) => {
                let fm_state = Arc::clone(&self.fm_state);
                let client = Arc::clone(&self.client);
                let tp = target_path.to_string();
                let dir = current_dir.to_string();
                fm_state.lock().unwrap().busy = true;
                self.rt.spawn(async move {
                    let res = client.delete(&target, &tp, is_dir).await;
                    let refreshed = if res.is_ok() {
                        client.list_dir(&target, &dir).await.ok()
                    } else {
                        None
                    };
                    let mut st = fm_state.lock().unwrap();
                    st.busy = false;
                    match res {
                        Ok(()) => {
                            st.status_msg = Some("Deleted".to_string());
                            if let Some(list) = refreshed {
                                st.entries = list.entries;
                            }
                        }
                        Err(e) => st.error_msg = Some(e.to_string()),
                    }
                });
            }
        }
    }

    fn ui_settings_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Server & Security Settings");
        ui.add_space(8.0);

        egui::Frame::group(ui.style())
            .inner_margin(14.0)
            .rounding(8.0)
            .show(ui, |ui| {
                egui::Grid::new("settings_grid")
                    .num_columns(2)
                    .spacing([16.0, 10.0])
                    .show(ui, |ui| {
                        ui.label("Device Display Name:");
                        ui.text_edit_singleline(&mut self.draft_device_name);
                        ui.end_row();

                        ui.label("FTP Port:");
                        ui.text_edit_singleline(&mut self.draft_ftp_port);
                        ui.end_row();

                        ui.label("HTTP WebUI Port:");
                        ui.text_edit_singleline(&mut self.draft_http_port);
                        ui.end_row();

                        ui.label("Auto-start server on launch:");
                        ui.checkbox(&mut self.draft_auto_start, "Enabled");
                        ui.end_row();

                        ui.label("Access Control:");
                        ui.checkbox(
                            &mut self.draft_allow_anon,
                            "Allow anonymous access on local network",
                        );
                        ui.end_row();

                        if !self.draft_allow_anon {
                            ui.label("Username:");
                            ui.text_edit_singleline(&mut self.draft_username);
                            ui.end_row();

                            ui.label("Password:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.draft_password).password(true),
                            );
                            ui.end_row();
                        }
                    });

                ui.add_space(12.0);
                if ui
                    .add(
                        egui::Button::new("Save Settings")
                            .fill(egui::Color32::from_rgb(37, 99, 235)),
                    )
                    .clicked()
                {
                    let ftp_port = self.draft_ftp_port.parse::<u16>().unwrap_or(2121);
                    let http_port = self.draft_http_port.parse::<u16>().unwrap_or(8080);
                    let was_running = self.runtime.is_running();
                    if was_running {
                        self.runtime.stop_servers();
                    }
                    let _ = self.runtime.state.update_config(|c| {
                        c.device_name = self.draft_device_name.trim().to_string();
                        c.ftp_port = ftp_port;
                        c.http_port = http_port;
                        c.auto_start = self.draft_auto_start;
                        c.auth.allow_anonymous = self.draft_allow_anon;
                        c.auth.username = self.draft_username.clone();
                        c.auth.password = self.draft_password.clone();
                    });
                    if was_running {
                        let _ = self.runtime.start_servers(self.rt.handle());
                    }
                    self.runtime.state.log("Settings saved".to_string());
                }
            });

        ui.add_space(14.0);
        ui.heading("Updates & About");
        egui::Frame::group(ui.style())
            .inner_margin(14.0)
            .rounding(8.0)
            .show(ui, |ui| {
                ui.label(format!("Lanvault v{} (Rust Native)", APP_VERSION));
                ui.label(
                    egui::RichText::new(
                        "Settings are stored in your user profile so newer Lanvault installers upgrade smoothly in-place without uninstalling.",
                    )
                    .weak(),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Check for Updates").clicked() {
                        self.check_for_updates();
                    }
                    if ui.button("Open GitHub Releases").clicked() {
                        let _ = open::that(format!("https://github.com/{}/releases", GITHUB_REPO));
                    }
                });
                let latest = self.fm_state.lock().unwrap().latest_release.clone();
                if let Some((tag, url)) = latest {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(format!("Latest release: {}", tag));
                        if ui.button("Download Update").clicked() {
                            let _ = open::that(url);
                        }
                    });
                }
            });
    }
}

impl eframe::App for LanvaultApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(std::time::Duration::from_millis(500));

        egui::TopBottomPanel::top("top_nav").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("LANVAULT").heading().strong());
                ui.separator();
                if ui
                    .selectable_label(self.tab == ActiveTab::Server, "Server & Folders")
                    .clicked()
                {
                    self.tab = ActiveTab::Server;
                }
                if ui
                    .selectable_label(self.tab == ActiveTab::FileManager, "File Manager")
                    .clicked()
                {
                    self.tab = ActiveTab::FileManager;
                }
                if ui
                    .selectable_label(self.tab == ActiveTab::Settings, "Settings & Updates")
                    .clicked()
                {
                    self.tab = ActiveTab::Settings;
                }
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            ActiveTab::Server => self.ui_server_tab(ui, ctx),
            ActiveTab::FileManager => self.ui_file_manager_tab(ui),
            ActiveTab::Settings => self.ui_settings_tab(ui),
        });
    }
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes == 0 {
        return "0 B".to_string();
    }
    let mut val = bytes as f64;
    let mut idx = 0usize;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{} B", bytes)
    } else {
        format!("{:.1} {}", val, UNITS[idx])
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Lanvault — LAN FTP Server & File Manager")
            .with_inner_size([1020.0, 720.0])
            .with_min_inner_size([760.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Lanvault",
        options,
        Box::new(|cc| Ok(Box::new(LanvaultApp::new(cc)))),
    )
}
