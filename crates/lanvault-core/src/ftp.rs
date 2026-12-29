use crate::vfs::{FileEntry, VfsError, VirtualFs};
use crate::ServerState;
use chrono::{DateTime, Datelike, Utc};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

enum DataMode {
    None,
    Passive(TcpListener),
    Active(SocketAddr),
}

pub async fn run_ftp_server(
    state: Arc<ServerState>,
    port: u16,
    mut shutdown_rx: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let bind_addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = TcpListener::bind(bind_addr).await?;
    state.log(format!("FTP server listening on 0.0.0.0:{}", port));

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    state.log("FTP server shutting down".to_string());
                    break;
                }
            }
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, peer_addr)) => {
                        let st = Arc::clone(&state);
                        tokio::spawn(async move {
                            st.inc_connections();
                            st.log(format!("FTP client connected: {}", peer_addr));
                            if let Err(e) = handle_ftp_client(stream, peer_addr, Arc::clone(&st)).await {
                                st.log(format!("FTP session {} ended: {}", peer_addr, e));
                            } else {
                                st.log(format!("FTP client disconnected: {}", peer_addr));
                            }
                            st.dec_connections();
                        });
                    }
                    Err(e) => {
                        state.log(format!("FTP accept error: {}", e));
                    }
                }
            }
        }
    }

    Ok(())
}

async fn handle_ftp_client(
    stream: TcpStream,
    peer_addr: SocketAddr,
    state: Arc<ServerState>,
) -> anyhow::Result<()> {
    let local_ip = match stream.local_addr() {
        Ok(SocketAddr::V4(v4)) if !v4.ip().is_unspecified() => *v4.ip(),
        _ => crate::net::primary_lan_ip(),
    };

    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    send_reply(&mut writer, 220, "Lanvault FTP Server Ready").await?;

    let mut pending_user: Option<String> = None;
    let mut authenticated = false;
    let mut cwd = "/".to_string();
    let mut data_mode = DataMode::None;
    let mut rename_from: Option<String> = None;
    let mut restart_offset: u64 = 0;

    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            continue;
        }

        let (cmd_raw, arg) = match trimmed.split_once(' ') {
            Some((c, a)) => (c, a.trim()),
            None => (trimmed, ""),
        };
        let cmd = cmd_raw.to_ascii_uppercase();

        match cmd.as_str() {
            "USER" => {
                pending_user = Some(arg.to_string());
                let cfg = state.config();
                if !cfg.auth.requires_auth() {
                    authenticated = true;
                    send_reply(&mut writer, 230, "Anonymous login ok, welcome to Lanvault").await?;
                } else {
                    send_reply(&mut writer, 331, "Username OK, password required").await?;
                }
            }
            "PASS" => {
                let user = pending_user.clone().unwrap_or_default();
                let cfg = state.config();
                if cfg.auth.verify(&user, arg) {
                    authenticated = true;
                    send_reply(&mut writer, 230, "User logged in, proceed").await?;
                } else {
                    authenticated = false;
                    send_reply(&mut writer, 530, "Invalid username or password").await?;
                }
            }
            "QUIT" => {
                send_reply(&mut writer, 221, "Goodbye from Lanvault").await?;
                break;
            }
            "NOOP" => {
                send_reply(&mut writer, 200, "NOOP ok").await?;
            }
            "SYST" => {
                send_reply(&mut writer, 215, "UNIX Type: L8").await?;
            }
            "FEAT" => {
                writer
                    .write_all(
                        b"211-Features:\r\n UTF8\r\n SIZE\r\n MDTM\r\n PASV\r\n EPSV\r\n MLST type*;size*;modify*;perm*;\r\n MLSD\r\n REST STREAM\r\n211 End\r\n",
                    )
                    .await?;
            }
            "OPTS" => {
                if arg.to_ascii_uppercase().starts_with("UTF8") {
                    send_reply(&mut writer, 200, "UTF8 mode enabled").await?;
                } else {
                    send_reply(&mut writer, 501, "Option not supported").await?;
                }
            }
            "AUTH" => {
                send_reply(&mut writer, 502, "AUTH not implemented; use plain FTP on LAN").await?;
            }
            _ => {
                if !authenticated {
                    let cfg = state.config();
                    if cfg.auth.requires_auth() {
                        send_reply(&mut writer, 530, "Please login with USER and PASS").await?;
                        continue;
                    } else {
                        authenticated = true;
                    }
                }

                let vfs = state.vfs();
                match cmd.as_str() {
                    "PWD" | "XPWD" => {
                        let escaped = cwd.replace('"', "\"\"");
                        send_reply(
                            &mut writer,
                            257,
                            &format!("\"{}\" is the current directory", escaped),
                        )
                        .await?;
                    }
                    "CWD" | "XCWD" => {
                        let target = if arg.is_empty() {
                            "/".to_string()
                        } else {
                            VirtualFs::normalize_virtual_path(&cwd, arg)
                        };
                        match vfs.stat(&target) {
                            Ok(entry) if entry.is_dir => {
                                cwd = target;
                                send_reply(&mut writer, 250, &format!("Directory changed to {}", cwd))
                                    .await?;
                            }
                            Ok(_) => {
                                send_reply(&mut writer, 550, "Not a directory").await?;
                            }
                            Err(e) => {
                                send_vfs_err(&mut writer, e).await?;
                            }
                        }
                    }
                    "CDUP" | "XCUP" => {
                        cwd = VirtualFs::normalize_virtual_path(&cwd, "..");
                        send_reply(&mut writer, 250, &format!("Directory changed to {}", cwd))
                            .await?;
                    }
                    "TYPE" => {
                        send_reply(&mut writer, 200, &format!("Type set to {}", arg)).await?;
                    }
                    "PASV" => {
                        match TcpListener::bind("0.0.0.0:0").await {
                            Ok(data_listener) => {
                                let port = data_listener.local_addr()?.port();
                                let octets = local_ip.octets();
                                let p1 = port / 256;
                                let p2 = port % 256;
                                data_mode = DataMode::Passive(data_listener);
                                send_reply(
                                    &mut writer,
                                    227,
                                    &format!(
                                        "Entering Passive Mode ({},{},{},{},{},{})",
                                        octets[0], octets[1], octets[2], octets[3], p1, p2
                                    ),
                                )
                                .await?;
                            }
                            Err(e) => {
                                send_reply(&mut writer, 425, &format!("PASV failed: {}", e)).await?;
                            }
                        }
                    }
                    "EPSV" => {
                        match TcpListener::bind("0.0.0.0:0").await {
                            Ok(data_listener) => {
                                let port = data_listener.local_addr()?.port();
                                data_mode = DataMode::Passive(data_listener);
                                send_reply(
                                    &mut writer,
                                    229,
                                    &format!("Entering Extended Passive Mode (|||{}|)", port),
                                )
                                .await?;
                            }
                            Err(e) => {
                                send_reply(&mut writer, 425, &format!("EPSV failed: {}", e)).await?;
                            }
                        }
                    }
                    "PORT" => {
                        let nums: Vec<u8> = arg
                            .split(',')
                            .filter_map(|p| p.trim().parse::<u8>().ok())
                            .collect();
                        if nums.len() == 6 {
                            let ip = Ipv4Addr::new(nums[0], nums[1], nums[2], nums[3]);
                            let port = ((nums[4] as u16) << 8) | (nums[5] as u16);
                            data_mode = DataMode::Active(SocketAddr::new(IpAddr::V4(ip), port));
                            send_reply(&mut writer, 200, "PORT command successful").await?;
                        } else {
                            send_reply(&mut writer, 501, "Invalid PORT arguments").await?;
                        }
                    }
                    "REST" => {
                        if let Ok(off) = arg.parse::<u64>() {
                            restart_offset = off;
                            send_reply(
                                &mut writer,
                                350,
                                &format!("Restarting at {}. Send STORE or RETRIEVE", off),
                            )
                            .await?;
                        } else {
                            send_reply(&mut writer, 501, "Invalid REST offset").await?;
                        }
                    }
                    "SIZE" => {
                        let target = VirtualFs::normalize_virtual_path(&cwd, arg);
                        match vfs.stat(&target) {
                            Ok(entry) if !entry.is_dir => {
                                send_reply(&mut writer, 213, &entry.size.to_string()).await?;
                            }
                            Ok(_) => send_reply(&mut writer, 550, "Not a plain file").await?,
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "MDTM" => {
                        let target = VirtualFs::normalize_virtual_path(&cwd, arg);
                        match vfs.stat(&target) {
                            Ok(entry) => {
                                let dt = DateTime::<Utc>::from_timestamp(entry.modified_ts, 0)
                                    .unwrap_or_else(Utc::now);
                                send_reply(&mut writer, 213, &dt.format("%Y%m%d%H%M%S").to_string())
                                    .await?;
                            }
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "MLST" => {
                        let target = if arg.is_empty() {
                            cwd.clone()
                        } else {
                            VirtualFs::normalize_virtual_path(&cwd, arg)
                        };
                        match vfs.stat(&target) {
                            Ok(entry) => {
                                let fact = format_mlst_entry(&entry);
                                writer
                                    .write_all(
                                        format!("250-Listing {}\r\n {}\r\n250 End\r\n", target, fact)
                                            .as_bytes(),
                                    )
                                    .await?;
                            }
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "LIST" | "NLST" | "MLSD" => {
                        // Ignore common flags like "-la" or "-a"
                        let cleaned_arg = if arg.starts_with('-') {
                            arg.split_once(' ').map(|(_, rest)| rest.trim()).unwrap_or("")
                        } else {
                            arg
                        };
                        let target = if cleaned_arg.is_empty() {
                            cwd.clone()
                        } else {
                            VirtualFs::normalize_virtual_path(&cwd, cleaned_arg)
                        };

                        match vfs.list_dir(&target) {
                            Ok((entries, _, _)) => {
                                send_reply(&mut writer, 150, "Opening data connection for listing")
                                    .await?;
                                match open_data_stream(&mut data_mode).await {
                                    Ok(mut data_stream) => {
                                        let mut payload = String::new();
                                        for e in &entries {
                                            match cmd.as_str() {
                                                "NLST" => {
                                                    payload.push_str(&e.name);
                                                    payload.push_str("\r\n");
                                                }
                                                "MLSD" => {
                                                    payload.push_str(&format_mlst_entry(e));
                                                    payload.push_str("\r\n");
                                                }
                                                _ => {
                                                    payload.push_str(&format_unix_list_entry(e));
                                                    payload.push_str("\r\n");
                                                }
                                            }
                                        }
                                        let _ = data_stream.write_all(payload.as_bytes()).await;
                                        let _ = data_stream.shutdown().await;
                                        send_reply(&mut writer, 226, "Directory send OK").await?;
                                    }
                                    Err(e) => {
                                        send_reply(
                                            &mut writer,
                                            425,
                                            &format!("Can't open data connection: {}", e),
                                        )
                                        .await?;
                                    }
                                }
                            }
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "RETR" => {
                        let target = VirtualFs::normalize_virtual_path(&cwd, arg);
                        match vfs.resolve_for_read(&target) {
                            Ok(real_path) => {
                                send_reply(&mut writer, 150, "Opening binary mode data connection")
                                    .await?;
                                match open_data_stream(&mut data_mode).await {
                                    Ok(mut data_stream) => {
                                        match tokio::fs::File::open(&real_path).await {
                                            Ok(mut file) => {
                                                if restart_offset > 0 {
                                                    let _ = file
                                                        .seek(std::io::SeekFrom::Start(restart_offset))
                                                        .await;
                                                    restart_offset = 0;
                                                }
                                                match tokio::io::copy(&mut file, &mut data_stream).await {
                                                    Ok(bytes) => {
                                                        let _ = data_stream.shutdown().await;
                                                        state.log(format!(
                                                            "FTP {} downloaded {} ({} bytes)",
                                                            peer_addr, target, bytes
                                                        ));
                                                        send_reply(
                                                            &mut writer,
                                                            226,
                                                            "Transfer complete",
                                                        )
                                                        .await?;
                                                    }
                                                    Err(e) => {
                                                        send_reply(
                                                            &mut writer,
                                                            426,
                                                            &format!("Transfer aborted: {}", e),
                                                        )
                                                        .await?;
                                                    }
                                                }
                                            }
                                            Err(e) => {
                                                send_reply(
                                                    &mut writer,
                                                    550,
                                                    &format!("Cannot open file: {}", e),
                                                )
                                                .await?;
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        send_reply(
                                            &mut writer,
                                            425,
                                            &format!("Can't open data connection: {}", e),
                                        )
                                        .await?;
                                    }
                                }
                            }
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "STOR" | "APPE" => {
                        let target = VirtualFs::normalize_virtual_path(&cwd, arg);
                        match vfs.resolve_for_write(&target) {
                            Ok(real_path) => {
                                send_reply(&mut writer, 150, "Ok to send data").await?;
                                match open_data_stream(&mut data_mode).await {
                                    Ok(mut data_stream) => {
                                        let open_res = if cmd == "APPE" {
                                            tokio::fs::OpenOptions::new()
                                                .create(true)
                                                .append(true)
                                                .open(&real_path)
                                                .await
                                        } else if restart_offset > 0 {
                                            let mut opts = tokio::fs::OpenOptions::new();
                                            opts.create(true).write(true);
                                            match opts.open(&real_path).await {
                                                Ok(mut f) => {
                                                    let _ = f
                                                        .seek(std::io::SeekFrom::Start(restart_offset))
                                                        .await;
                                                    restart_offset = 0;
                                                    Ok(f)
                                                }
                                                Err(e) => Err(e),
                                            }
                                        } else {
                                            tokio::fs::File::create(&real_path).await
                                        };

                                        match open_res {
                                            Ok(mut file) => {
                                                match tokio::io::copy(&mut data_stream, &mut file).await {
                                                    Ok(bytes) => {
                                                        let _ = file.flush().await;
                                                        state.log(format!(
                                                            "FTP {} uploaded {} ({} bytes)",
                                                            peer_addr, target, bytes
                                                        ));
                                                        send_reply(
                                                            &mut writer,
                                                            226,
                                                            "Transfer complete",
                                                        )
                                                        .await?;
                                                    }
                                                    Err(e) => {
                                                        send_reply(
                                                            &mut writer,
                                                            426,
                                                            &format!("Write error: {}", e),
                                                        )
                                                        .await?;
                                                    }
                                                }
                                            }
                                            Err(e) => {
                                                send_reply(
                                                    &mut writer,
                                                    550,
                                                    &format!("Failed to open target: {}", e),
                                                )
                                                .await?;
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        send_reply(
                                            &mut writer,
                                            425,
                                            &format!("Can't open data connection: {}", e),
                                        )
                                        .await?;
                                    }
                                }
                            }
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "MKD" | "XMKD" => {
                        let target = VirtualFs::normalize_virtual_path(&cwd, arg);
                        match vfs.create_dir(&target) {
                            Ok(()) => {
                                state.log(format!("FTP {} created dir {}", peer_addr, target));
                                send_reply(&mut writer, 257, &format!("\"{}\" created", target))
                                    .await?;
                            }
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "RMD" | "XRMD" => {
                        let target = VirtualFs::normalize_virtual_path(&cwd, arg);
                        match vfs.remove_empty_dir(&target) {
                            Ok(()) => {
                                state.log(format!("FTP {} removed dir {}", peer_addr, target));
                                send_reply(&mut writer, 250, "Directory removed").await?;
                            }
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "DELE" => {
                        let target = VirtualFs::normalize_virtual_path(&cwd, arg);
                        match vfs.delete(&target) {
                            Ok(()) => {
                                state.log(format!("FTP {} deleted {}", peer_addr, target));
                                send_reply(&mut writer, 250, "File deleted").await?;
                            }
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "RNFR" => {
                        let target = VirtualFs::normalize_virtual_path(&cwd, arg);
                        match vfs.resolve_for_write(&target) {
                            Ok(real) if real.exists() => {
                                rename_from = Some(target);
                                send_reply(&mut writer, 350, "Ready for RNTO").await?;
                            }
                            Ok(_) => send_reply(&mut writer, 550, "File not found").await?,
                            Err(e) => send_vfs_err(&mut writer, e).await?,
                        }
                    }
                    "RNTO" => {
                        if let Some(from) = rename_from.take() {
                            let to = VirtualFs::normalize_virtual_path(&cwd, arg);
                            match vfs.rename(&from, &to) {
                                Ok(()) => {
                                    state.log(format!("FTP {} renamed {} -> {}", peer_addr, from, to));
                                    send_reply(&mut writer, 250, "Rename successful").await?;
                                }
                                Err(e) => send_vfs_err(&mut writer, e).await?,
                            }
                        } else {
                            send_reply(&mut writer, 503, "RNFR required first").await?;
                        }
                    }
                    _ => {
                        send_reply(&mut writer, 502, &format!("Command '{}' not implemented", cmd))
                            .await?;
                    }
                }
            }
        }
    }

    Ok(())
}

async fn open_data_stream(mode: &mut DataMode) -> anyhow::Result<TcpStream> {
    let taken = std::mem::replace(mode, DataMode::None);
    match taken {
        DataMode::Passive(listener) => {
            let (stream, _) =
                tokio::time::timeout(std::time::Duration::from_secs(20), listener.accept()).await??;
            Ok(stream)
        }
        DataMode::Active(addr) => {
            let stream =
                tokio::time::timeout(std::time::Duration::from_secs(20), TcpStream::connect(addr))
                    .await??;
            Ok(stream)
        }
        DataMode::None => anyhow::bail!("Use PASV, EPSV, or PORT first"),
    }
}

async fn send_reply<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    code: u16,
    msg: &str,
) -> std::io::Result<()> {
    writer
        .write_all(format!("{} {}\r\n", code, msg).as_bytes())
        .await?;
    writer.flush().await
}

async fn send_vfs_err<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    err: VfsError,
) -> std::io::Result<()> {
    let code = match err {
        VfsError::PermissionDenied(_) => 550,
        VfsError::NotFound(_) => 550,
        VfsError::AlreadyExists(_) => 550,
        VfsError::InvalidPath(_) => 553,
        VfsError::Io(_) => 451,
    };
    send_reply(writer, code, &err.to_string()).await
}

fn format_unix_list_entry(e: &FileEntry) -> String {
    let perms = match (e.is_dir, e.can_read, e.can_write) {
        (true, true, true) => "drwxrwxr-x",
        (true, true, false) => "dr-xr-xr-x",
        (true, false, true) => "d-wx-wx---",
        (true, false, false) => "d---------",
        (false, true, true) => "-rw-rw-r--",
        (false, true, false) => "-r--r--r--",
        (false, false, true) => "--w--w----",
        (false, false, false) => "----------",
    };
    let dt = DateTime::<Utc>::from_timestamp(e.modified_ts, 0).unwrap_or_else(Utc::now);
    let now = Utc::now();
    let date_str = if dt.year() == now.year() {
        dt.format("%b %e %H:%M").to_string()
    } else {
        dt.format("%b %e  %Y").to_string()
    };
    format!(
        "{} 1 lanvault lanvault {:>12} {} {}",
        perms, e.size, date_str, e.name
    )
}

fn format_mlst_entry(e: &FileEntry) -> String {
    let kind = if e.is_dir { "dir" } else { "file" };
    let dt = DateTime::<Utc>::from_timestamp(e.modified_ts, 0).unwrap_or_else(Utc::now);
    let mut perm = String::new();
    if e.is_dir {
        if e.can_read {
            perm.push_str("el");
        }
        if e.can_write {
            perm.push_str("cmfp");
        }
    } else {
        if e.can_read {
            perm.push('r');
        }
        if e.can_write {
            perm.push_str("adfw");
        }
    }
    format!(
        "type={};size={};modify={};perm={}; {}",
        kind,
        e.size,
        dt.format("%Y%m%d%H%M%S"),
        perm,
        e.name
    )
}
