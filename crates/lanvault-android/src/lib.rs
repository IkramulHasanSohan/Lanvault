use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jstring};
use jni::JNIEnv;
use lanvault_core::client::{RemoteClient, RemoteProtocol, RemoteTarget};
use lanvault_core::config::{AppConfig, SharedFolder};
use lanvault_core::LanvaultRuntime;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

struct AndroidEngine {
    rt: tokio::runtime::Runtime,
    runtime: Arc<LanvaultRuntime>,
    client: RemoteClient,
}

static ENGINE: OnceLock<AndroidEngine> = OnceLock::new();

fn get_string(env: &mut JNIEnv, s: JString) -> String {
    env.get_string(&s)
        .map(|js| js.into())
        .unwrap_or_default()
}

fn to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s)
        .map(|js| js.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

fn json_ok<T: serde::Serialize>(val: &T) -> String {
    serde_json::json!({ "ok": true, "data": val }).to_string()
}

fn json_err(msg: impl ToString) -> String {
    serde_json::json!({ "ok": false, "error": msg.to_string() }).to_string()
}

fn with_engine<F: FnOnce(&AndroidEngine) -> String>(f: F) -> String {
    match ENGINE.get() {
        Some(engine) => f(engine),
        None => json_err("Lanvault native engine not initialized"),
    }
}

fn make_target(
    host: String,
    port: jint,
    protocol: String,
    username: String,
    password: String,
) -> RemoteTarget {
    let proto = if protocol.eq_ignore_ascii_case("ftp") {
        RemoteProtocol::Ftp
    } else {
        RemoteProtocol::LanvaultHttp
    };
    RemoteTarget {
        host,
        port: port.clamp(1, 65535) as u16,
        protocol: proto,
        username,
        password,
    }
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_init(
    mut env: JNIEnv,
    _class: JClass,
    config_dir: JString,
) -> jstring {
    let dir_str = get_string(&mut env, config_dir);
    let out = if ENGINE.get().is_some() {
        with_engine(|e| json_ok(&e.runtime.status()))
    } else {
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(e) => return to_jstring(&mut env, &json_err(e)),
        };
        let cfg_path = PathBuf::from(&dir_str).join("config.json");
        let cfg = AppConfig::load_from(&cfg_path).unwrap_or_default();
        let runtime = Arc::new(LanvaultRuntime::new(cfg, Some(cfg_path)));
        runtime.start_discovery(rt.handle());
        let status = runtime.status();
        let _ = ENGINE.set(AndroidEngine {
            rt,
            runtime,
            client: RemoteClient::new(),
        });
        json_ok(&status)
    };
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_startServer(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = with_engine(|e| match e.runtime.start_servers(e.rt.handle()) {
        Ok(()) => json_ok(&e.runtime.status()),
        Err(err) => json_err(err),
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_stopServer(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = with_engine(|e| {
        e.runtime.stop_servers();
        json_ok(&e.runtime.status())
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_getStatus(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = with_engine(|e| json_ok(&e.runtime.status()));
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_getConfig(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = with_engine(|e| json_ok(&e.runtime.state.config()));
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_saveSettings(
    mut env: JNIEnv,
    _class: JClass,
    device_name: JString,
    ftp_port: jint,
    http_port: jint,
    allow_anon: jboolean,
    username: JString,
    password: JString,
) -> jstring {
    let name = get_string(&mut env, device_name);
    let user = get_string(&mut env, username);
    let pass = get_string(&mut env, password);
    let out = with_engine(|e| {
        let was_running = e.runtime.is_running();
        if was_running {
            e.runtime.stop_servers();
        }
        let res = e.runtime.state.update_config(|c| {
            if !name.trim().is_empty() {
                c.device_name = name.trim().to_string();
            }
            c.ftp_port = ftp_port.clamp(1024, 65535) as u16;
            c.http_port = http_port.clamp(1024, 65535) as u16;
            c.auth.allow_anonymous = allow_anon != 0;
            c.auth.username = user;
            c.auth.password = pass;
        });
        if was_running {
            let _ = e.runtime.start_servers(e.rt.handle());
        }
        match res {
            Ok(cfg) => json_ok(&cfg),
            Err(err) => json_err(err),
        }
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_addShare(
    mut env: JNIEnv,
    _class: JClass,
    name: JString,
    path: JString,
    can_read: jboolean,
    can_write: jboolean,
) -> jstring {
    let name_s = get_string(&mut env, name);
    let path_s = get_string(&mut env, path);
    let out = with_engine(|e| {
        let p = PathBuf::from(&path_s);
        if !p.exists() || !p.is_dir() {
            return json_err(format!("Folder does not exist or is inaccessible: {}", path_s));
        }
        let share = SharedFolder::new(name_s, p, can_read != 0, can_write != 0);
        match e.runtime.state.update_config(|c| {
            c.add_share(share);
        }) {
            Ok(cfg) => json_ok(&cfg),
            Err(err) => json_err(err),
        }
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_updateShare(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    enabled: jboolean,
    can_read: jboolean,
    can_write: jboolean,
) -> jstring {
    let id_s = get_string(&mut env, id);
    let out = with_engine(|e| {
        match e.runtime.state.update_config(|c| {
            if let Some(s) = c.shares.iter_mut().find(|s| s.id == id_s) {
                s.enabled = enabled != 0;
                s.can_read = can_read != 0;
                s.can_write = can_write != 0;
            }
        }) {
            Ok(cfg) => json_ok(&cfg),
            Err(err) => json_err(err),
        }
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_removeShare(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jstring {
    let id_s = get_string(&mut env, id);
    let out = with_engine(|e| {
        match e.runtime.state.update_config(|c| {
            c.remove_share(&id_s);
        }) {
            Ok(cfg) => json_ok(&cfg),
            Err(err) => json_err(err),
        }
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_getLogs(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = with_engine(|e| json_ok(&e.runtime.state.recent_logs()));
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_getPeers(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let out = with_engine(|e| json_ok(&e.runtime.discovered_peers()));
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_listLocalDir(
    mut env: JNIEnv,
    _class: JClass,
    vpath: JString,
) -> jstring {
    let path_s = get_string(&mut env, vpath);
    let out = with_engine(|e| match e.runtime.state.vfs().list_dir(&path_s) {
        Ok((entries, can_read, can_write)) => json_ok(&serde_json::json!({
            "path": path_s,
            "can_read": can_read,
            "can_write": can_write,
            "entries": entries
        })),
        Err(err) => json_err(err),
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_localMkdir(
    mut env: JNIEnv,
    _class: JClass,
    vpath: JString,
) -> jstring {
    let path_s = get_string(&mut env, vpath);
    let out = with_engine(|e| match e.runtime.state.vfs().create_dir(&path_s) {
        Ok(()) => json_ok(&true),
        Err(err) => json_err(err),
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_localRename(
    mut env: JNIEnv,
    _class: JClass,
    from: JString,
    to: JString,
) -> jstring {
    let from_s = get_string(&mut env, from);
    let to_s = get_string(&mut env, to);
    let out = with_engine(|e| match e.runtime.state.vfs().rename(&from_s, &to_s) {
        Ok(()) => json_ok(&true),
        Err(err) => json_err(err),
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_localDelete(
    mut env: JNIEnv,
    _class: JClass,
    vpath: JString,
) -> jstring {
    let path_s = get_string(&mut env, vpath);
    let out = with_engine(|e| match e.runtime.state.vfs().delete(&path_s) {
        Ok(()) => json_ok(&true),
        Err(err) => json_err(err),
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_listRemoteDir(
    mut env: JNIEnv,
    _class: JClass,
    host: JString,
    port: jint,
    protocol: JString,
    username: JString,
    password: JString,
    vpath: JString,
) -> jstring {
    let target = make_target(
        get_string(&mut env, host),
        port,
        get_string(&mut env, protocol),
        get_string(&mut env, username),
        get_string(&mut env, password),
    );
    let path_s = get_string(&mut env, vpath);
    let out = with_engine(|e| {
        match e.rt.block_on(e.client.list_dir(&target, &path_s)) {
            Ok(list) => json_ok(&list),
            Err(err) => json_err(err),
        }
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_remoteDownload(
    mut env: JNIEnv,
    _class: JClass,
    host: JString,
    port: jint,
    protocol: JString,
    username: JString,
    password: JString,
    remote_path: JString,
    local_dest: JString,
) -> jstring {
    let target = make_target(
        get_string(&mut env, host),
        port,
        get_string(&mut env, protocol),
        get_string(&mut env, username),
        get_string(&mut env, password),
    );
    let rpath = get_string(&mut env, remote_path);
    let ldest = PathBuf::from(get_string(&mut env, local_dest));
    let out = with_engine(|e| {
        match e.rt.block_on(e.client.download_file(&target, &rpath, &ldest)) {
            Ok(bytes) => json_ok(&bytes),
            Err(err) => json_err(err),
        }
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_remoteUpload(
    mut env: JNIEnv,
    _class: JClass,
    host: JString,
    port: jint,
    protocol: JString,
    username: JString,
    password: JString,
    remote_dir: JString,
    local_src: JString,
) -> jstring {
    let target = make_target(
        get_string(&mut env, host),
        port,
        get_string(&mut env, protocol),
        get_string(&mut env, username),
        get_string(&mut env, password),
    );
    let rdir = get_string(&mut env, remote_dir);
    let lsrc = PathBuf::from(get_string(&mut env, local_src));
    let out = with_engine(|e| {
        match e.rt.block_on(e.client.upload_file(&target, &rdir, &lsrc)) {
            Ok(()) => json_ok(&true),
            Err(err) => json_err(err),
        }
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_remoteMkdir(
    mut env: JNIEnv,
    _class: JClass,
    host: JString,
    port: jint,
    protocol: JString,
    username: JString,
    password: JString,
    remote_path: JString,
) -> jstring {
    let target = make_target(
        get_string(&mut env, host),
        port,
        get_string(&mut env, protocol),
        get_string(&mut env, username),
        get_string(&mut env, password),
    );
    let rpath = get_string(&mut env, remote_path);
    let out = with_engine(|e| match e.rt.block_on(e.client.mkdir(&target, &rpath)) {
        Ok(()) => json_ok(&true),
        Err(err) => json_err(err),
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_remoteRename(
    mut env: JNIEnv,
    _class: JClass,
    host: JString,
    port: jint,
    protocol: JString,
    username: JString,
    password: JString,
    from: JString,
    to: JString,
) -> jstring {
    let target = make_target(
        get_string(&mut env, host),
        port,
        get_string(&mut env, protocol),
        get_string(&mut env, username),
        get_string(&mut env, password),
    );
    let from_s = get_string(&mut env, from);
    let to_s = get_string(&mut env, to);
    let out = with_engine(|e| {
        match e.rt.block_on(e.client.rename(&target, &from_s, &to_s)) {
            Ok(()) => json_ok(&true),
            Err(err) => json_err(err),
        }
    });
    to_jstring(&mut env, &out)
}

#[no_mangle]
pub extern "system" fn Java_com_lanvault_app_NativeBridge_remoteDelete(
    mut env: JNIEnv,
    _class: JClass,
    host: JString,
    port: jint,
    protocol: JString,
    username: JString,
    password: JString,
    remote_path: JString,
    is_dir: jboolean,
) -> jstring {
    let target = make_target(
        get_string(&mut env, host),
        port,
        get_string(&mut env, protocol),
        get_string(&mut env, username),
        get_string(&mut env, password),
    );
    let rpath = get_string(&mut env, remote_path);
    let out = with_engine(|e| {
        match e
            .rt
            .block_on(e.client.delete(&target, &rpath, is_dir != 0))
        {
            Ok(()) => json_ok(&true),
            Err(err) => json_err(err),
        }
    });
    to_jstring(&mut env, &out)
}
