# Lanvault

**Lanvault** is an open-source, cross-platform **Android** and **Windows** application written in **Rust** that lets you allocate specific folders on your phone or PC as a sandboxed **FTP server** and **Browser WebUI** with per-folder **Read** and **Write** permissions—and browse any Lanvault or FTP device on the same network either from a browser or natively inside the app's built-in file manager.

## Features

- **Per-Folder Permission Allocation**: Expose only the exact folders you choose, with independent **Read** (list/download) and **Write** (upload/create/rename/delete) toggles and strict virtual-root path sandboxing.
- **Built-in Rust FTP Server (RFC 959 / RFC 3659)**: Compatible with Windows File Explorer, FileZilla, Solid Explorer, and Lanvault's own native client (supports `PASV`, `EPSV`, `MLSD`, `LIST`, `RETR`, `STOR`, `MKD`, `RMD`, `DELE`, `RNFR`/`RNTO`, `SIZE`, `MDTM`, `REST`).
- **Built-in Browser WebUI**: Open `http://<device-ip>:8080` from any browser on the same Wi-Fi/LAN for a fast, offline-ready file manager with drag-and-drop uploads, grid/list views, search, sorting, and inline media/image/PDF/text previews.
- **Native In-App File Manager & LAN Auto-Discovery**: Both Windows and Android apps auto-discover nearby Lanvault instances over UDP broadcast and include a native file manager that connects to Lanvault HTTP or standard FTP servers.
- **Smooth In-Place Updates (No Uninstall Needed)**:
  - **Android**: Fixed `applicationId` (`com.lanvault.app`), permanent release signing keystore wired into Gradle `assembleRelease`, and monotonic `versionCode` derived automatically from Git version tags (`vMAJOR.MINOR.PATCH`).
  - **Windows**: Fixed Inno Setup `AppId`, `CloseApplications=yes`/`RestartApplications=yes`, user config preserved in `%APPDATA%\Lanvault\config.json`, and Authenticode code signing wired via GitHub Secrets.

## Architecture

```text
Lanvault/
├── crates/
│   ├── lanvault-core/      # Shared Rust engine: VFS sandbox, FTP server, Axum HTTP/WebUI, UDP discovery, remote client
│   ├── lanvault-desktop/   # Native Windows/Linux Rust GUI app (eframe/egui) -> lanvault.exe
│   └── lanvault-android/   # Rust JNI shared library (liblanvault_android.so) compiled via cargo-ndk
├── android/                # Android Gradle project (Material 3 UI + Foreground Service + assembleRelease signing)
├── installer/              # Windows Inno Setup in-place upgrade installer (lanvault.iss)
└── .github/workflows/
    └── release-apk.yml     # Automated signed APK + EXE release pipeline triggered by v* tags
```

## Publishing a New Release

Push any semver tag (e.g., `v1.0.0`, `v1.0.1`):

```bash
git tag v1.0.0
git push origin v1.0.0
```

GitHub Actions (`.github/workflows/release-apk.yml`) automatically:
1. Compiles the Rust Android native libraries (`arm64-v8a`, `armeabi-v7a`, `x86_64`) via `cargo-ndk`, signs the release APK via `./gradlew assembleRelease` using your permanent keystore in GitHub Secrets, and increments `versionCode`.
2. Compiles the Windows Rust desktop binary (`lanvault.exe`), signs it with your permanent Windows Authenticode certificate, and packages & signs the Inno Setup in-place upgrade installer.
3. Publishes the `.apk`, Windows setup `.exe`, Windows portable `.exe`, and `SHA256SUMS.txt` to **GitHub Releases**.

## Required GitHub Secrets

| Secret | Purpose |
| --- | --- |
| `ANDROID_KEYSTORE_BASE64` | Base64-encoded permanent Android release keystore (`.jks`) |
| `ANDROID_KEYSTORE_PASSWORD` | Password for the Android release keystore |
| `ANDROID_KEY_ALIAS` | Key alias inside the Android release keystore (`lanvault`) |
| `ANDROID_KEY_PASSWORD` | Key password for the Android signing key |
| `WINDOWS_CERT_BASE64` | Base64-encoded permanent Windows Authenticode certificate (`.pfx`) |
| `WINDOWS_CERT_PASSWORD` | Password for the Windows `.pfx` certificate |
