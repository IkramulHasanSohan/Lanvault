use crate::vfs::FileEntry;
use crate::web::{ListResponse, ServerInfo};
use anyhow::{bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RemoteProtocol {
    /// Connects to another Lanvault instance via its HTTP REST API (fast, rich metadata)
    LanvaultHttp,
    /// Connects to any standard FTP server on the LAN (RFC 959)
    Ftp,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteTarget {
    pub host: String,
    pub port: u16,
    pub protocol: RemoteProtocol,
    pub username: String,
    pub password: String,
}

impl RemoteTarget {
    pub fn lanvault_http(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            protocol: RemoteProtocol::LanvaultHttp,
            username: String::new(),
            password: String::new(),
        }
    }

    pub fn ftp(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            protocol: RemoteProtocol::Ftp,
            username: "anonymous".to_string(),
            password: String::new(),
        }
    }

    fn base_http_url(&self) -> String {
        let host = self.host.trim().trim_start_matches("http://").trim_start_matches("https://").trim_end_matches('/');
        format!("http://{}:{}", host, self.port)
    }

    fn basic_auth_header(&self) -> Option<String> {
        if self.username.is_empty() && self.password.is_empty() {
            return None;
        }
        let encoded = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", self.username, self.password));
        Some(format!("Basic {}", encoded))
    }
}

pub struct RemoteClient {
    http: reqwest::Client,
}

impl Default for RemoteClient {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http }
    }

    pub async fn fetch_info(&self, target: &RemoteTarget) -> Result<ServerInfo> {
        let url = format!("{}/api/info", target.base_http_url());
        let resp = self.http.get(&url).send().await?.error_for_status()?;
        Ok(resp.json::<ServerInfo>().await?)
    }

    pub async fn list_dir(&self, target: &RemoteTarget, path: &str) -> Result<ListResponse> {
        match target.protocol {
            RemoteProtocol::LanvaultHttp => {
                let url = format!(
                    "{}/api/list?path={}",
                    target.base_http_url(),
                    urlencoding::encode(path)
                );
                let mut req = self.http.get(&url);
                if let Some(auth) = target.basic_auth_header() {
                    req = req.header("Authorization", auth);
                }
                let resp = req.send().await?;
                if !resp.status().is_success() {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    bail!("HTTP {}: {}", status, body);
                }
                Ok(resp.json::<ListResponse>().await?)
            }
            RemoteProtocol::Ftp => ftp_list_dir(target, path).await,
        }
    }

    pub async fn download_file(
        &self,
        target: &RemoteTarget,
        remote_path: &str,
        local_dest: &Path,
    ) -> Result<u64> {
        match target.protocol {
            RemoteProtocol::LanvaultHttp => {
                let url = format!(
                    "{}/api/download?path={}",
                    target.base_http_url(),
                    urlencoding::encode(remote_path)
                );
                let mut req = self.http.get(&url);
                if let Some(auth) = target.basic_auth_header() {
                    req = req.header("Authorization", auth);
                }
                let mut resp = req.send().await?.error_for_status()?;
                let mut file = tokio::fs::File::create(local_dest).await?;
                let mut total = 0u64;
                while let Some(chunk) = resp.chunk().await? {
                    file.write_all(&chunk).await?;
                    total += chunk.len() as u64;
                }
                file.flush().await?;
                Ok(total)
            }
            RemoteProtocol::Ftp => ftp_download_file(target, remote_path, local_dest).await,
        }
    }

    pub async fn upload_file(
        &self,
        target: &RemoteTarget,
        remote_dir: &str,
        local_src: &Path,
    ) -> Result<()> {
        let filename = local_src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .context("Invalid local file path")?;

        match target.protocol {
            RemoteProtocol::LanvaultHttp => {
                let bytes = tokio::fs::read(local_src).await?;
                let part = reqwest::multipart::Part::bytes(bytes).file_name(filename);
                let form = reqwest::multipart::Form::new().part("file", part);
                let url = format!(
                    "{}/api/upload?path={}",
                    target.base_http_url(),
                    urlencoding::encode(remote_dir)
                );
                let mut req = self.http.post(&url).multipart(form);
                if let Some(auth) = target.basic_auth_header() {
                    req = req.header("Authorization", auth);
                }
                let resp = req.send().await?;
                if !resp.status().is_success() {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    bail!("Upload failed ({}): {}", status, body);
                }
                Ok(())
            }
            RemoteProtocol::Ftp => {
                let remote_file = if remote_dir == "/" {
                    format!("/{}", filename)
                } else {
                    format!("{}/{}", remote_dir.trim_end_matches('/'), filename)
                };
                ftp_upload_file(target, &remote_file, local_src).await
            }
        }
    }

    pub async fn mkdir(&self, target: &RemoteTarget, remote_path: &str) -> Result<()> {
        match target.protocol {
            RemoteProtocol::LanvaultHttp => {
                let url = format!("{}/api/mkdir", target.base_http_url());
                let mut req = self
                    .http
                    .post(&url)
                    .json(&serde_json::json!({ "path": remote_path }));
                if let Some(auth) = target.basic_auth_header() {
                    req = req.header("Authorization", auth);
                }
                let resp = req.send().await?;
                if !resp.status().is_success() {
                    bail!("mkdir failed: {}", resp.text().await.unwrap_or_default());
                }
                Ok(())
            }
            RemoteProtocol::Ftp => ftp_simple_cmd(target, &format!("MKD {}", remote_path)).await,
        }
    }

    pub async fn rename(&self, target: &RemoteTarget, from: &str, to: &str) -> Result<()> {
        match target.protocol {
            RemoteProtocol::LanvaultHttp => {
                let url = format!("{}/api/rename", target.base_http_url());
                let mut req = self
                    .http
                    .post(&url)
                    .json(&serde_json::json!({ "from": from, "to": to }));
                if let Some(auth) = target.basic_auth_header() {
                    req = req.header("Authorization", auth);
                }
                let resp = req.send().await?;
                if !resp.status().is_success() {
                    bail!("rename failed: {}", resp.text().await.unwrap_or_default());
                }
                Ok(())
            }
            RemoteProtocol::Ftp => ftp_rename(target, from, to).await,
        }
    }

    pub async fn delete(&self, target: &RemoteTarget, remote_path: &str, is_dir: bool) -> Result<()> {
        match target.protocol {
            RemoteProtocol::LanvaultHttp => {
                let url = format!("{}/api/delete", target.base_http_url());
                let mut req = self
                    .http
                    .post(&url)
                    .json(&serde_json::json!({ "path": remote_path }));
                if let Some(auth) = target.basic_auth_header() {
                    req = req.header("Authorization", auth);
                }
                let resp = req.send().await?;
                if !resp.status().is_success() {
                    bail!("delete failed: {}", resp.text().await.unwrap_or_default());
                }
                Ok(())
            }
            RemoteProtocol::Ftp => {
                let cmd = if is_dir {
                    format!("RMD {}", remote_path)
                } else {
                    format!("DELE {}", remote_path)
                };
                ftp_simple_cmd(target, &cmd).await
            }
        }
    }
}

// ============================================================================
// Native Rust FTP Client Implementation (Passive Mode)
// ============================================================================

struct FtpConn {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
    host: String,
}

impl FtpConn {
    async fn connect(target: &RemoteTarget) -> Result<Self> {
        let host = target
            .host
            .trim()
            .trim_start_matches("ftp://")
            .trim_end_matches('/')
            .to_string();
        let addr = format!("{}:{}", host, target.port);
        let stream = TcpStream::connect(&addr)
            .await
            .with_context(|| format!("Failed to connect to FTP server {}", addr))?;
        let (r, w) = stream.into_split();
        let mut conn = Self {
            reader: BufReader::new(r),
            writer: w,
            host,
        };
        let (code, msg) = conn.read_reply().await?;
        if code != 220 {
            bail!("Unexpected FTP greeting {}: {}", code, msg);
        }

        let user = if target.username.is_empty() {
            "anonymous"
        } else {
            &target.username
        };
        let (code, msg) = conn.cmd(&format!("USER {}", user)).await?;
        if code == 331 {
            let (code2, msg2) = conn.cmd(&format!("PASS {}", target.password)).await?;
            if code2 != 230 {
                bail!("FTP login failed ({}): {}", code2, msg2);
            }
        } else if code != 230 {
            bail!("FTP USER rejected ({}): {}", code, msg);
        }

        let _ = conn.cmd("TYPE I").await;
        Ok(conn)
    }

    async fn read_reply(&mut self) -> Result<(u16, String)> {
        let mut first = String::new();
        let n = self.reader.read_line(&mut first).await?;
        if n == 0 {
            bail!("FTP connection closed unexpectedly");
        }
        let code: u16 = first
            .get(0..3)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if first.as_bytes().get(3) == Some(&b'-') {
            let end_prefix = format!("{} ", code);
            let mut full = first;
            loop {
                let mut next = String::new();
                if self.reader.read_line(&mut next).await? == 0 {
                    break;
                }
                let done = next.starts_with(&end_prefix);
                full.push_str(&next);
                if done {
                    break;
                }
            }
            Ok((code, full.trim().to_string()))
        } else {
            Ok((code, first.trim().to_string()))
        }
    }

    async fn cmd(&mut self, command: &str) -> Result<(u16, String)> {
        self.writer
            .write_all(format!("{}\r\n", command).as_bytes())
            .await?;
        self.writer.flush().await?;
        self.read_reply().await
    }

    async fn open_passive(&mut self) -> Result<TcpStream> {
        let (code, msg) = self.cmd("EPSV").await?;
        if code == 229 {
            if let Some(start) = msg.find("(|||") {
                let rest = &msg[start + 4..];
                if let Some(end) = rest.find('|') {
                    if let Ok(port) = rest[..end].parse::<u16>() {
                        return Ok(TcpStream::connect((self.host.as_str(), port)).await?);
                    }
                }
            }
        }
        let (code, msg) = self.cmd("PASV").await?;
        if code != 227 {
            bail!("PASV failed ({}): {}", code, msg);
        }
        let start = msg.find('(').context("Malformed PASV reply")?;
        let end = msg.find(')').context("Malformed PASV reply")?;
        let nums: Vec<u16> = msg[start + 1..end]
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        if nums.len() != 6 {
            bail!("Malformed PASV address: {}", msg);
        }
        let port = nums[4] * 256 + nums[5];
        Ok(TcpStream::connect((self.host.as_str(), port)).await?)
    }
}

async fn ftp_list_dir(target: &RemoteTarget, path: &str) -> Result<ListResponse> {
    let mut conn = FtpConn::connect(target).await?;
    let mut data = conn.open_passive().await?;
    let (code, msg) = conn.cmd(&format!("MLSD {}", path)).await?;
    let use_mlsd = code == 150 || code == 125;

    let mut raw = String::new();
    if use_mlsd {
        data.read_to_string(&mut raw).await?;
        let _ = conn.read_reply().await;
    } else {
        drop(data);
        let mut data2 = conn.open_passive().await?;
        let (code2, msg2) = conn.cmd(&format!("LIST {}", path)).await?;
        if code2 != 150 && code2 != 125 {
            bail!("FTP LIST failed ({}): {} / {}", code2, msg, msg2);
        }
        data2.read_to_string(&mut raw).await?;
        let _ = conn.read_reply().await;
    }
    let _ = conn.cmd("QUIT").await;

    let mut entries = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if use_mlsd {
            if let Some((facts, name)) = trimmed.split_once(' ') {
                let mut is_dir = false;
                let mut size = 0u64;
                let mut can_write = true;
                for fact in facts.split(';') {
                    if let Some((k, v)) = fact.split_once('=') {
                        match k.to_ascii_lowercase().as_str() {
                            "type" => is_dir = v.eq_ignore_ascii_case("dir"),
                            "size" => size = v.parse().unwrap_or(0),
                            "perm" => {
                                can_write = v.contains('w') || v.contains('c') || v.contains('d');
                            }
                            _ => {}
                        }
                    }
                }
                let entry_path = if path == "/" {
                    format!("/{}", name)
                } else {
                    format!("{}/{}", path.trim_end_matches('/'), name)
                };
                entries.push(FileEntry {
                    name: name.to_string(),
                    path: entry_path,
                    is_dir,
                    size,
                    modified_ts: 0,
                    can_read: true,
                    can_write,
                    mime: if is_dir {
                        "inode/directory".to_string()
                    } else {
                        mime_guess::from_path(name)
                            .first_or_octet_stream()
                            .essence_str()
                            .to_string()
                    },
                });
            }
        } else {
            // Basic UNIX LIST parser fallback
            let parts: Vec<&str> = trimmed.splitn(9, char::is_whitespace).filter(|s| !s.is_empty()).collect();
            if parts.len() >= 9 {
                let is_dir = parts[0].starts_with('d');
                let size = parts[4].parse().unwrap_or(0);
                let name = parts[8..].join(" ");
                let entry_path = if path == "/" {
                    format!("/{}", name)
                } else {
                    format!("{}/{}", path.trim_end_matches('/'), name)
                };
                entries.push(FileEntry {
                    name: name.clone(),
                    path: entry_path,
                    is_dir,
                    size,
                    modified_ts: 0,
                    can_read: true,
                    can_write: true,
                    mime: if is_dir {
                        "inode/directory".to_string()
                    } else {
                        mime_guess::from_path(&name)
                            .first_or_octet_stream()
                            .essence_str()
                            .to_string()
                    },
                });
            }
        }
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(ListResponse {
        path: path.to_string(),
        can_read: true,
        can_write: path != "/",
        entries,
    })
}

async fn ftp_download_file(target: &RemoteTarget, remote_path: &str, local_dest: &Path) -> Result<u64> {
    let mut conn = FtpConn::connect(target).await?;
    let mut data = conn.open_passive().await?;
    let (code, msg) = conn.cmd(&format!("RETR {}", remote_path)).await?;
    if code != 150 && code != 125 {
        bail!("FTP RETR failed ({}): {}", code, msg);
    }
    let mut file = tokio::fs::File::create(local_dest).await?;
    let bytes = tokio::io::copy(&mut data, &mut file).await?;
    file.flush().await?;
    drop(data);
    let _ = conn.read_reply().await;
    let _ = conn.cmd("QUIT").await;
    Ok(bytes)
}

async fn ftp_upload_file(target: &RemoteTarget, remote_path: &str, local_src: &Path) -> Result<()> {
    let mut conn = FtpConn::connect(target).await?;
    let mut data = conn.open_passive().await?;
    let (code, msg) = conn.cmd(&format!("STOR {}", remote_path)).await?;
    if code != 150 && code != 125 {
        bail!("FTP STOR failed ({}): {}", code, msg);
    }
    let mut file = tokio::fs::File::open(local_src).await?;
    tokio::io::copy(&mut file, &mut data).await?;
    data.shutdown().await?;
    drop(data);
    let (done_code, done_msg) = conn.read_reply().await?;
    let _ = conn.cmd("QUIT").await;
    if done_code >= 400 {
        bail!("FTP STOR error ({}): {}", done_code, done_msg);
    }
    Ok(())
}

async fn ftp_simple_cmd(target: &RemoteTarget, command: &str) -> Result<()> {
    let mut conn = FtpConn::connect(target).await?;
    let (code, msg) = conn.cmd(command).await?;
    let _ = conn.cmd("QUIT").await;
    if code >= 400 {
        bail!("FTP error ({}): {}", code, msg);
    }
    Ok(())
}

async fn ftp_rename(target: &RemoteTarget, from: &str, to: &str) -> Result<()> {
    let mut conn = FtpConn::connect(target).await?;
    let (code1, msg1) = conn.cmd(&format!("RNFR {}", from)).await?;
    if code1 != 350 {
        bail!("FTP RNFR failed ({}): {}", code1, msg1);
    }
    let (code2, msg2) = conn.cmd(&format!("RNTO {}", to)).await?;
    let _ = conn.cmd("QUIT").await;
    if code2 >= 400 {
        bail!("FTP RNTO failed ({}): {}", code2, msg2);
    }
    Ok(())
}
