package com.lanvault.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import org.json.JSONObject

class LanvaultService : Service() {

    companion object {
        const val CHANNEL_ID = "lanvault_server_channel"
        const val NOTIF_ID = 1001
        const val ACTION_START = "com.lanvault.app.ACTION_START"
        const val ACTION_STOP = "com.lanvault.app.ACTION_STOP"
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                NativeBridge.stopServer()
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            else -> {
                NativeBridge.init(filesDir.absolutePath)
                val statusJson = NativeBridge.startServer()
                val text = try {
                    val data = JSONObject(statusJson).optJSONObject("data")
                    val ftp = data?.optString("ftp_url") ?: ""
                    val http = data?.optString("http_url") ?: ""
                    "FTP: $ftp  •  WebUI: $http"
                } catch (_: Exception) {
                    "Lanvault FTP & WebUI server running"
                }
                startForeground(NOTIF_ID, buildNotification(text))
                return START_STICKY
            }
        }
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Lanvault Server",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                description = "Keeps the Lanvault FTP and WebUI server running in the background"
            }
            val nm = getSystemService(NotificationManager::class.java)
            nm.createNotificationChannel(channel)
        }
    }

    private fun buildNotification(contentText: String): Notification {
        val openIntent = Intent(this, MainActivity::class.java)
        val openPending = PendingIntent.getActivity(
            this,
            0,
            openIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )

        val stopIntent = Intent(this, LanvaultService::class.java).apply {
            action = ACTION_STOP
        }
        val stopPending = PendingIntent.getService(
            this,
            1,
            stopIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("Lanvault Server Running")
            .setContentText(contentText)
            .setSmallIcon(android.R.drawable.ic_menu_share)
            .setOngoing(true)
            .setContentIntent(openPending)
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Stop", stopPending)
            .build()
    }
}
