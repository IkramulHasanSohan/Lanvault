package com.lanvault.app

object NativeBridge {
    init {
        System.loadLibrary("lanvault_android")
    }

    external fun init(configDir: String): String
    external fun startServer(): String
    external fun stopServer(): String
    external fun getStatus(): String
    external fun getConfig(): String
    external fun saveSettings(
        deviceName: String,
        ftpPort: Int,
        httpPort: Int,
        allowAnon: Boolean,
        username: String,
        password: String
    ): String

    external fun addShare(
        name: String,
        path: String,
        canRead: Boolean,
        canWrite: Boolean
    ): String

    external fun updateShare(
        id: String,
        enabled: Boolean,
        canRead: Boolean,
        canWrite: Boolean
    ): String

    external fun removeShare(id: String): String
    external fun getLogs(): String
    external fun getPeers(): String

    external fun listLocalDir(vpath: String): String
    external fun localMkdir(vpath: String): String
    external fun localRename(from: String, to: String): String
    external fun localDelete(vpath: String): String

    external fun listRemoteDir(
        host: String,
        port: Int,
        protocol: String,
        username: String,
        password: String,
        vpath: String
    ): String

    external fun remoteDownload(
        host: String,
        port: Int,
        protocol: String,
        username: String,
        password: String,
        remotePath: String,
        localDest: String
    ): String

    external fun remoteUpload(
        host: String,
        port: Int,
        protocol: String,
        username: String,
        password: String,
        remoteDir: String,
        localSrc: String
    ): String

    external fun remoteMkdir(
        host: String,
        port: Int,
        protocol: String,
        username: String,
        password: String,
        remotePath: String
    ): String

    external fun remoteRename(
        host: String,
        port: Int,
        protocol: String,
        username: String,
        password: String,
        from: String,
        to: String
    ): String

    external fun remoteDelete(
        host: String,
        port: Int,
        protocol: String,
        username: String,
        password: String,
        remotePath: String,
        isDir: Boolean
    ): String
}
