package com.lanvault.app

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Typeface
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.provider.Settings
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.RadioButton
import android.widget.RadioGroup
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import com.google.android.material.appbar.MaterialToolbar
import com.google.android.material.bottomnavigation.BottomNavigationView
import com.google.android.material.button.MaterialButton
import com.google.android.material.card.MaterialCardView
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.util.concurrent.Executors

class MainActivity : AppCompatActivity() {

    private val bgExecutor = Executors.newSingleThreadExecutor()
    private val mainHandler = Handler(Looper.getMainLooper())

    private lateinit var contentContainer: FrameLayout
    private lateinit var serverScroll: ScrollView
    private lateinit var filesScroll: ScrollView
    private lateinit var settingsScroll: ScrollView

    // Server tab views
    private lateinit var permBanner: MaterialCardView
    private lateinit var statusTitle: TextView
    private lateinit var statusSub: TextView
    private lateinit var toggleServerBtn: MaterialButton
    private lateinit var ftpUrlText: TextView
    private lateinit var httpUrlText: TextView
    private lateinit var sharesContainer: LinearLayout
    private lateinit var logsText: TextView

    // File manager state & views
    private var fmIsRemote = false
    private var fmRemoteHost = "192.168.1.100"
    private var fmRemotePort = 8080
    private var fmRemoteProto = "http"
    private var fmRemoteUser = ""
    private var fmRemotePass = ""
    private var fmCurrentPath = "/"
    private var fmCanWrite = false
    private lateinit var fmPeersContainer: LinearLayout
    private lateinit var fmSourceLabel: TextView
    private lateinit var fmPathLabel: TextView
    private lateinit var fmUpBtn: Button
    private lateinit var fmUploadBtn: Button
    private lateinit var fmMkdirBtn: Button
    private lateinit var fmEntriesContainer: LinearLayout

    // Settings views
    private lateinit var setDeviceName: EditText
    private lateinit var setFtpPort: EditText
    private lateinit var setHttpPort: EditText
    private lateinit var setAllowAnon: Switch
    private lateinit var setUsername: EditText
    private lateinit var setPassword: EditText
    private lateinit var setVersionLabel: TextView

    private val refreshTick = object : Runnable {
        override fun run() {
            refreshServerUi()
            refreshPeersUi()
            mainHandler.postDelayed(this, 2000)
        }
    }

    private val folderPickerLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocumentTree()
    ) { uri: Uri? ->
        if (uri != null) {
            val resolved = resolveTreeUriToPath(uri)
            showAllocateFolderDialog(resolved ?: Environment.getExternalStorageDirectory().absolutePath)
        }
    }

    private val fileUploadPickerLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri: Uri? ->
        if (uri != null) {
            uploadPickedUri(uri)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        NativeBridge.init(filesDir.absolutePath)
        requestNotificationPermissionIfNeeded()

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        }

        val toolbar = MaterialToolbar(this).apply {
            title = "Lanvault"
            subtitle = "Rust LAN FTP & WebUI Server"
        }
        root.addView(toolbar)

        contentContainer = FrameLayout(this).apply {
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f
            )
        }

        serverScroll = buildServerTab()
        filesScroll = buildFileManagerTab()
        settingsScroll = buildSettingsTab()

        contentContainer.addView(serverScroll)
        contentContainer.addView(filesScroll)
        contentContainer.addView(settingsScroll)
        showTab(0)

        root.addView(contentContainer)

        val bottomNav = BottomNavigationView(this).apply {
            inflateMenu(R.menu.bottom_nav_menu)
            setOnItemSelectedListener { item ->
                when (item.itemId) {
                    R.id.nav_server -> showTab(0)
                    R.id.nav_files -> {
                        showTab(1)
                        refreshFileManager()
                    }
                    R.id.nav_settings -> {
                        showTab(2)
                        loadSettingsForm()
                    }
                }
                true
            }
        }
        root.addView(bottomNav)

        setContentView(root)
        refreshServerUi()
        loadSettingsForm()
        refreshFileManager()
    }

    override fun onResume() {
        super.onResume()
        updatePermissionBanner()
        mainHandler.post(refreshTick)
    }

    override fun onPause() {
        super.onPause()
        mainHandler.removeCallbacks(refreshTick)
    }

    private fun showTab(index: Int) {
        serverScroll.visibility = if (index == 0) View.VISIBLE else View.GONE
        filesScroll.visibility = if (index == 1) View.VISIBLE else View.GONE
        settingsScroll.visibility = if (index == 2) View.VISIBLE else View.GONE
    }

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).toInt()

    private fun makeCard(): MaterialCardView = MaterialCardView(this).apply {
        radius = dp(12).toFloat()
        cardElevation = dp(2).toFloat()
        val lp = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        )
        lp.setMargins(0, 0, 0, dp(12))
        layoutParams = lp
    }

    private fun buildServerTab(): ScrollView {
        val scroll = ScrollView(this)
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(12), dp(16), dp(24))
        }

        // Storage Permission Banner
        permBanner = makeCard().apply {
            val inner = LinearLayout(this@MainActivity).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(dp(14), dp(14), dp(14), dp(14))
            }
            inner.addView(TextView(this@MainActivity).apply {
                text = "Storage Permission Needed"
                setTypeface(null, Typeface.BOLD)
                textSize = 15f
            })
            inner.addView(TextView(this@MainActivity).apply {
                text = "Grant file access so Lanvault can serve your chosen folders over FTP and WebUI."
                textSize = 13f
            })
            inner.addView(MaterialButton(this@MainActivity).apply {
                text = "Grant Storage Permission"
                setOnClickListener { requestStoragePermission() }
            })
            addView(inner)
        }
        col.addView(permBanner)

        // Server Status Card
        val statusCard = makeCard()
        val statusInner = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(16), dp(16), dp(16))
        }
        statusTitle = TextView(this).apply {
            text = "Server Stopped"
            textSize = 18f
            setTypeface(null, Typeface.BOLD)
        }
        statusSub = TextView(this).apply {
            text = "Start server to share allocated folders on Wi-Fi"
            textSize = 13f
        }
        toggleServerBtn = MaterialButton(this).apply {
            text = "Start FTP & WebUI Server"
            setOnClickListener { toggleServer() }
        }
        ftpUrlText = TextView(this).apply {
            typeface = Typeface.MONOSPACE
            textSize = 13f
            setPadding(0, dp(8), 0, dp(2))
            setOnClickListener { copyToClipboard("FTP URL", text.toString().removePrefix("FTP: ")) }
        }
        httpUrlText = TextView(this).apply {
            typeface = Typeface.MONOSPACE
            textSize = 13f
            setPadding(0, dp(2), 0, dp(8))
            setOnClickListener { copyToClipboard("WebUI URL", text.toString().removePrefix("WebUI: ")) }
        }
        val urlBtns = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            addView(Button(this@MainActivity).apply {
                text = "Copy FTP"
                setOnClickListener {
                    copyToClipboard("FTP URL", ftpUrlText.text.toString().removePrefix("FTP: "))
                }
            })
            addView(Button(this@MainActivity).apply {
                text = "Open WebUI"
                setOnClickListener {
                    val url = httpUrlText.text.toString().removePrefix("WebUI: ").trim()
                    if (url.startsWith("http")) {
                        startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
                    }
                }
            })
        }
        statusInner.addView(statusTitle)
        statusInner.addView(statusSub)
        statusInner.addView(toggleServerBtn)
        statusInner.addView(ftpUrlText)
        statusInner.addView(httpUrlText)
        statusInner.addView(urlBtns)
        statusCard.addView(statusInner)
        col.addView(statusCard)

        // Allocated Folders Card
        val sharesCard = makeCard()
        val sharesInner = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(16), dp(16), dp(16))
        }
        sharesInner.addView(TextView(this).apply {
            text = "Allocated Folders & Permissions"
            textSize = 16f
            setTypeface(null, Typeface.BOLD)
        })
        sharesInner.addView(TextView(this).apply {
            text = "Only folders listed here are accessible on your network."
            textSize = 12f
        })
        val addRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, dp(8), 0, dp(8))
            addView(MaterialButton(this@MainActivity).apply {
                text = "+ Pick Folder"
                setOnClickListener { folderPickerLauncher.launch(null) }
            })
            addView(Button(this@MainActivity).apply {
                text = "+ Custom Path"
                setOnClickListener {
                    val defaultPath = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS).absolutePath
                    showAllocateFolderDialog(defaultPath)
                }
            })
        }
        sharesInner.addView(addRow)

        sharesContainer = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        sharesInner.addView(sharesContainer)
        sharesCard.addView(sharesInner)
        col.addView(sharesCard)

        // Activity Log Card
        val logCard = makeCard()
        val logInner = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(14), dp(14), dp(14), dp(14))
        }
        logInner.addView(TextView(this).apply {
            text = "Activity Log"
            textSize = 15f
            setTypeface(null, Typeface.BOLD)
        })
        logsText = TextView(this).apply {
            typeface = Typeface.MONOSPACE
            textSize = 11f
            text = "No activity yet."
            setPadding(0, dp(6), 0, 0)
        }
        logInner.addView(logsText)
        logCard.addView(logInner)
        col.addView(logCard)

        scroll.addView(col)
        return scroll
    }

    private fun buildFileManagerTab(): ScrollView {
        val scroll = ScrollView(this)
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(12), dp(16), dp(24))
        }

        // Source & Discovered LAN Peers Card
        val sourceCard = makeCard()
        val sourceInner = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(14), dp(14), dp(14), dp(14))
        }
        sourceInner.addView(TextView(this).apply {
            text = "File Manager — Local & LAN Devices"
            textSize = 16f
            setTypeface(null, Typeface.BOLD)
        })
        fmSourceLabel = TextView(this).apply {
            text = "Source: This Device (Local Shares)"
            textSize = 13f
            setPadding(0, dp(4), 0, dp(8))
        }
        sourceInner.addView(fmSourceLabel)

        val srcBtns = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            addView(Button(this@MainActivity).apply {
                text = "Local Shares"
                setOnClickListener {
                    fmIsRemote = false
                    fmCurrentPath = "/"
                    fmSourceLabel.text = "Source: This Device (Local Shares)"
                    refreshFileManager()
                }
            })
            addView(MaterialButton(this@MainActivity).apply {
                text = "Connect LAN Server"
                setOnClickListener { showManualConnectDialog() }
            })
        }
        sourceInner.addView(srcBtns)

        fmPeersContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, dp(6), 0, 0)
        }
        sourceInner.addView(fmPeersContainer)
        sourceCard.addView(sourceInner)
        col.addView(sourceCard)

        // Browser Toolbar + Entries Card
        val fmCard = makeCard()
        val fmInner = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(14), dp(14), dp(14), dp(14))
        }
        fmPathLabel = TextView(this).apply {
            text = "/"
            typeface = Typeface.MONOSPACE
            setTypeface(null, Typeface.BOLD)
            textSize = 14f
            setPadding(0, 0, 0, dp(8))
        }
        fmInner.addView(fmPathLabel)

        val actionsRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            fmUpBtn = Button(this@MainActivity).apply {
                text = "Up"
                setOnClickListener {
                    fmCurrentPath = parentVirtualPath(fmCurrentPath)
                    refreshFileManager()
                }
            }
            addView(fmUpBtn)
            addView(Button(this@MainActivity).apply {
                text = "Refresh"
                setOnClickListener { refreshFileManager() }
            })
            fmMkdirBtn = Button(this@MainActivity).apply {
                text = "+ Folder"
                setOnClickListener { showCreateFolderDialog() }
            }
            addView(fmMkdirBtn)
            fmUploadBtn = Button(this@MainActivity).apply {
                text = "Upload"
                setOnClickListener { fileUploadPickerLauncher.launch(arrayOf("*/*")) }
            }
            addView(fmUploadBtn)
        }
        fmInner.addView(actionsRow)

        fmEntriesContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, dp(8), 0, 0)
        }
        fmInner.addView(fmEntriesContainer)
        fmCard.addView(fmInner)
        col.addView(fmCard)

        scroll.addView(col)
        return scroll
    }

    private fun buildSettingsTab(): ScrollView {
        val scroll = ScrollView(this)
        val col = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(12), dp(16), dp(24))
        }

        val card = makeCard()
        val inner = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(16), dp(16), dp(16))
        }
        inner.addView(TextView(this).apply {
            text = "Server & Security Settings"
            textSize = 17f
            setTypeface(null, Typeface.BOLD)
            setPadding(0, 0, 0, dp(10))
        })

        inner.addView(TextView(this).apply { text = "Device Display Name" })
        setDeviceName = EditText(this)
        inner.addView(setDeviceName)

        inner.addView(TextView(this).apply { text = "FTP Port (default 2121)" })
        setFtpPort = EditText(this).apply { inputType = InputType.TYPE_CLASS_NUMBER }
        inner.addView(setFtpPort)

        inner.addView(TextView(this).apply { text = "HTTP WebUI Port (default 8080)" })
        setHttpPort = EditText(this).apply { inputType = InputType.TYPE_CLASS_NUMBER }
        inner.addView(setHttpPort)

        setAllowAnon = Switch(this).apply {
            text = "Allow Anonymous LAN Access"
            setPadding(0, dp(8), 0, dp(8))
        }
        inner.addView(setAllowAnon)

        inner.addView(TextView(this).apply { text = "Username (when anonymous is off)" })
        setUsername = EditText(this)
        inner.addView(setUsername)

        inner.addView(TextView(this).apply { text = "Password" })
        setPassword = EditText(this).apply {
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        }
        inner.addView(setPassword)

        inner.addView(MaterialButton(this).apply {
            text = "Save Settings"
            setOnClickListener { saveSettings() }
        })

        card.addView(inner)
        col.addView(card)

        // Updates & About Card
        val aboutCard = makeCard()
        val aboutInner = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(16), dp(16), dp(16))
        }
        aboutInner.addView(TextView(this).apply {
            text = "About & Smooth Updates"
            textSize = 16f
            setTypeface(null, Typeface.BOLD)
        })
        setVersionLabel = TextView(this).apply {
            val vName = try {
                packageManager.getPackageInfo(packageName, 0).versionName
            } catch (_: Exception) {
                "1.0.0"
            }
            text = "Lanvault v$vName (Rust Core)\nSigned with a permanent release key so newer APKs update in-place without uninstalling."
            textSize = 13f
            setPadding(0, dp(6), 0, dp(10))
        }
        aboutInner.addView(setVersionLabel)
        aboutInner.addView(Button(this).apply {
            text = "Check GitHub Releases"
            setOnClickListener {
                startActivity(
                    Intent(
                        Intent.ACTION_VIEW,
                        Uri.parse("https://github.com/IkramulHasanSohan/Lanvault/releases")
                    )
                )
            }
        })
        aboutCard.addView(aboutInner)
        col.addView(aboutCard)

        scroll.addView(col)
        return scroll
    }

    private fun toggleServer() {
        val status = JSONObject(NativeBridge.getStatus()).optJSONObject("data")
        val running = status?.optBoolean("running", false) ?: false
        val svcIntent = Intent(this, LanvaultService::class.java).apply {
            action = if (running) LanvaultService.ACTION_STOP else LanvaultService.ACTION_START
        }
        if (running) {
            startService(svcIntent)
        } else {
            ContextCompat.startForegroundService(this, svcIntent)
        }
        mainHandler.postDelayed({ refreshServerUi() }, 350)
    }

    private fun refreshServerUi() {
        val statusResp = JSONObject(NativeBridge.getStatus())
        val data = statusResp.optJSONObject("data") ?: return
        val running = data.optBoolean("running", false)
        val deviceName = data.optString("device_name", "Lanvault")
        val ftpUrl = data.optString("ftp_url", "")
        val httpUrl = data.optString("http_url", "")
        val conns = data.optInt("active_connections", 0)
        val sharesCount = data.optInt("share_count", 0)

        statusTitle.text = if (running) "$deviceName — RUNNING" else "$deviceName — STOPPED"
        statusSub.text = "Active FTP clients: $conns  •  Allocated folders: $sharesCount"
        toggleServerBtn.text = if (running) "Stop Server" else "Start FTP & WebUI Server"
        ftpUrlText.text = "FTP: $ftpUrl"
        httpUrlText.text = "WebUI: $httpUrl"

        renderSharesList()

        val logsResp = JSONObject(NativeBridge.getLogs())
        val arr = logsResp.optJSONArray("data")
        if (arr != null && arr.length() > 0) {
            val sb = StringBuilder()
            val start = maxOf(0, arr.length() - 12)
            for (i in start until arr.length()) {
                sb.append(arr.optString(i)).append('\n')
            }
            logsText.text = sb.toString().trim()
        }
    }

    private fun renderSharesList() {
        val cfg = JSONObject(NativeBridge.getConfig()).optJSONObject("data") ?: return
        val shares = cfg.optJSONArray("shares") ?: JSONArray()
        sharesContainer.removeAllViews()

        if (shares.length() == 0) {
            sharesContainer.addView(TextView(this).apply {
                text = "No folders allocated yet. Tap '+ Pick Folder' to expose a folder."
                textSize = 13f
                setPadding(0, dp(6), 0, dp(4))
            })
            return
        }

        for (i in 0 until shares.length()) {
            val s = shares.getJSONObject(i)
            val id = s.getString("id")
            val name = s.getString("name")
            val path = s.getString("path")
            val enabled = s.optBoolean("enabled", true)
            val canRead = s.optBoolean("can_read", true)
            val canWrite = s.optBoolean("can_write", false)

            val row = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                setPadding(0, dp(8), 0, dp(8))
            }
            row.addView(TextView(this).apply {
                text = "/$name"
                setTypeface(null, Typeface.BOLD)
                textSize = 14f
            })
            row.addView(TextView(this).apply {
                text = path
                textSize = 11f
            })

            val controls = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
            }
            val cbRead = CheckBox(this).apply {
                text = "Read"
                isChecked = canRead
            }
            val cbWrite = CheckBox(this).apply {
                text = "Write"
                isChecked = canWrite
            }
            val cbEn = CheckBox(this).apply {
                text = "On"
                isChecked = enabled
            }
            val applyChange = {
                NativeBridge.updateShare(id, cbEn.isChecked, cbRead.isChecked, cbWrite.isChecked)
                toast("Updated /$name permissions")
            }
            cbRead.setOnClickListener { applyChange() }
            cbWrite.setOnClickListener { applyChange() }
            cbEn.setOnClickListener { applyChange() }

            val delBtn = Button(this).apply {
                text = "Remove"
                setOnClickListener {
                    NativeBridge.removeShare(id)
                    refreshServerUi()
                }
            }
            controls.addView(cbEn)
            controls.addView(cbRead)
            controls.addView(cbWrite)
            controls.addView(delBtn)
            row.addView(controls)
            sharesContainer.addView(row)
        }
    }

    private fun showAllocateFolderDialog(initialPath: String) {
        val layout = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(12), dp(20), dp(8))
        }
        val pathEdit = EditText(this).apply {
            hint = "Folder path on device"
            setText(initialPath)
        }
        val aliasEdit = EditText(this).apply {
            hint = "Share alias (e.g. Photos)"
            setText(File(initialPath).name.ifBlank { "Shared" })
        }
        val cbRead = CheckBox(this).apply {
            text = "Allow Read (List & Download)"
            isChecked = true
        }
        val cbWrite = CheckBox(this).apply {
            text = "Allow Write (Upload, Create, Rename, Delete)"
            isChecked = true
        }
        layout.addView(TextView(this).apply { text = "Share Alias:" })
        layout.addView(aliasEdit)
        layout.addView(TextView(this).apply { text = "Folder Path:" })
        layout.addView(pathEdit)
        layout.addView(cbRead)
        layout.addView(cbWrite)

        AlertDialog.Builder(this)
            .setTitle("Allocate Folder")
            .setView(layout)
            .setPositiveButton("Allocate") { _, _ ->
                val res = JSONObject(
                    NativeBridge.addShare(
                        aliasEdit.text.toString().ifBlank { "Shared" },
                        pathEdit.text.toString().trim(),
                        cbRead.isChecked,
                        cbWrite.isChecked
                    )
                )
                if (res.optBoolean("ok", false)) {
                    toast("Folder allocated!")
                    refreshServerUi()
                } else {
                    toast(res.optString("error", "Failed to add folder"))
                }
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private fun refreshPeersUi() {
        val resp = JSONObject(NativeBridge.getPeers())
        val peers = resp.optJSONArray("data") ?: return
        fmPeersContainer.removeAllViews()
        if (peers.length() == 0) {
            fmPeersContainer.addView(TextView(this).apply {
                text = "Scanning LAN for other Lanvault devices..."
                textSize = 12f
            })
            return
        }
        for (i in 0 until peers.length()) {
            val p = peers.getJSONObject(i)
            val name = p.optString("name", "Peer")
            val ip = p.optString("ip", "")
            val httpPort = p.optInt("http_port", 8080)
            val platform = p.optString("platform", "")
            fmPeersContainer.addView(Button(this).apply {
                text = "Connect: $name ($platform • $ip)"
                setOnClickListener {
                    fmIsRemote = true
                    fmRemoteHost = ip
                    fmRemotePort = httpPort
                    fmRemoteProto = "http"
                    fmCurrentPath = "/"
                    fmSourceLabel.text = "Source: $name ($ip:$httpPort)"
                    refreshFileManager()
                }
            })
        }
    }

    private fun showManualConnectDialog() {
        val layout = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(12), dp(20), dp(8))
        }
        val radioGroup = RadioGroup(this).apply { orientation = RadioGroup.HORIZONTAL }
        val rbHttp = RadioButton(this).apply { text = "Lanvault HTTP"; isChecked = fmRemoteProto != "ftp" }
        val rbFtp = RadioButton(this).apply { text = "Standard FTP"; isChecked = fmRemoteProto == "ftp" }
        radioGroup.addView(rbHttp)
        radioGroup.addView(rbFtp)

        val hostEdit = EditText(this).apply { hint = "Host / IP (e.g. 192.168.1.10)"; setText(fmRemoteHost) }
        val portEdit = EditText(this).apply {
            hint = "Port"
            inputType = InputType.TYPE_CLASS_NUMBER
            setText(fmRemotePort.toString())
        }
        rbHttp.setOnClickListener { portEdit.setText("8080") }
        rbFtp.setOnClickListener { portEdit.setText("2121") }

        val userEdit = EditText(this).apply { hint = "Username (optional)"; setText(fmRemoteUser) }
        val passEdit = EditText(this).apply {
            hint = "Password (optional)"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            setText(fmRemotePass)
        }

        layout.addView(radioGroup)
        layout.addView(hostEdit)
        layout.addView(portEdit)
        layout.addView(userEdit)
        layout.addView(passEdit)

        AlertDialog.Builder(this)
            .setTitle("Connect to LAN Server")
            .setView(layout)
            .setPositiveButton("Connect") { _, _ ->
                fmIsRemote = true
                fmRemoteProto = if (rbFtp.isChecked) "ftp" else "http"
                fmRemoteHost = hostEdit.text.toString().trim()
                fmRemotePort = portEdit.text.toString().toIntOrNull() ?: if (rbFtp.isChecked) 2121 else 8080
                fmRemoteUser = userEdit.text.toString()
                fmRemotePass = passEdit.text.toString()
                fmCurrentPath = "/"
                fmSourceLabel.text = "Source: ${fmRemoteProto.uppercase()}://$fmRemoteHost:$fmRemotePort"
                refreshFileManager()
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private fun refreshFileManager() {
        fmPathLabel.text = fmCurrentPath
        fmUpBtn.isEnabled = fmCurrentPath != "/"

        bgExecutor.execute {
            val raw = if (fmIsRemote) {
                NativeBridge.listRemoteDir(
                    fmRemoteHost, fmRemotePort, fmRemoteProto, fmRemoteUser, fmRemotePass, fmCurrentPath
                )
            } else {
                NativeBridge.listLocalDir(fmCurrentPath)
            }
            val resp = JSONObject(raw)
            mainHandler.post {
                fmEntriesContainer.removeAllViews()
                if (!resp.optBoolean("ok", false)) {
                    fmCanWrite = false
                    fmUploadBtn.isEnabled = false
                    fmMkdirBtn.isEnabled = false
                    fmEntriesContainer.addView(TextView(this).apply {
                        text = "Error: ${resp.optString("error", "Unable to list directory")}"
                    })
                    return@post
                }
                val data = resp.getJSONObject("data")
                fmCanWrite = data.optBoolean("can_write", false)
                fmUploadBtn.isEnabled = fmCanWrite && fmIsRemote
                fmMkdirBtn.isEnabled = fmCanWrite
                val entries = data.optJSONArray("entries") ?: JSONArray()
                if (entries.length() == 0) {
                    fmEntriesContainer.addView(TextView(this).apply {
                        text = "Folder is empty."
                        setPadding(0, dp(8), 0, dp(8))
                    })
                    return@post
                }
                for (i in 0 until entries.length()) {
                    val e = entries.getJSONObject(i)
                    val name = e.getString("name")
                    val path = e.getString("path")
                    val isDir = e.getBoolean("is_dir")
                    val size = e.optLong("size", 0L)
                    val canW = e.optBoolean("can_write", false)

                    val itemBtn = Button(this).apply {
                        isAllCaps = false
                        gravity = Gravity.START or Gravity.CENTER_VERTICAL
                        val prefix = if (isDir) "[DIR] " else "[FILE] "
                        val suffix = if (isDir) {
                            if (fmCurrentPath == "/") (if (canW) "  (R/W)" else "  (RO)") else ""
                        } else {
                            "  (${formatSize(size)})"
                        }
                        text = "$prefix$name$suffix"
                        setOnClickListener {
                            if (isDir) {
                                fmCurrentPath = path
                                refreshFileManager()
                            } else {
                                showEntryActionsDialog(name, path, false)
                            }
                        }
                        setOnLongClickListener {
                            if (fmCurrentPath != "/") {
                                showEntryActionsDialog(name, path, isDir)
                            }
                            true
                        }
                    }
                    fmEntriesContainer.addView(itemBtn)
                }
            }
        }
    }

    private fun showEntryActionsDialog(name: String, path: String, isDir: Boolean) {
        val options = mutableListOf<String>()
        if (!isDir && fmIsRemote) options.add("Download to Downloads/Lanvault")
        if (fmCanWrite && fmCurrentPath != "/") {
            options.add("Rename")
            options.add("Delete")
        }
        if (options.isEmpty()) return

        AlertDialog.Builder(this)
            .setTitle(name)
            .setItems(options.toTypedArray()) { _, which ->
                when (options[which]) {
                    "Download to Downloads/Lanvault" -> downloadRemoteFile(name, path)
                    "Rename" -> showRenameDialog(name, path)
                    "Delete" -> performDelete(path, isDir)
                }
            }
            .show()
    }

    private fun downloadRemoteFile(name: String, remotePath: String) {
        val dlDir = File(
            Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS),
            "Lanvault"
        ).apply { mkdirs() }
        val dest = File(dlDir, name)
        toast("Downloading $name...")
        bgExecutor.execute {
            val raw = NativeBridge.remoteDownload(
                fmRemoteHost, fmRemotePort, fmRemoteProto, fmRemoteUser, fmRemotePass,
                remotePath, dest.absolutePath
            )
            val resp = JSONObject(raw)
            mainHandler.post {
                if (resp.optBoolean("ok", false)) {
                    toast("Saved to ${dest.absolutePath}")
                } else {
                    toast("Download failed: ${resp.optString("error")}")
                }
            }
        }
    }

    private fun uploadPickedUri(uri: Uri) {
        if (!fmIsRemote) {
            toast("Switch to a remote LAN peer to upload files")
            return
        }
        val fileName = queryFileName(uri) ?: "upload.bin"
        val tempFile = File(cacheDir, fileName)
        toast("Uploading $fileName...")
        bgExecutor.execute {
            try {
                contentResolver.openInputStream(uri)?.use { input ->
                    FileOutputStream(tempFile).use { output -> input.copyTo(output) }
                }
                val raw = NativeBridge.remoteUpload(
                    fmRemoteHost, fmRemotePort, fmRemoteProto, fmRemoteUser, fmRemotePass,
                    fmCurrentPath, tempFile.absolutePath
                )
                tempFile.delete()
                val resp = JSONObject(raw)
                mainHandler.post {
                    if (resp.optBoolean("ok", false)) {
                        toast("Uploaded $fileName")
                        refreshFileManager()
                    } else {
                        toast("Upload failed: ${resp.optString("error")}")
                    }
                }
            } catch (e: Exception) {
                mainHandler.post { toast("Upload error: ${e.message}") }
            }
        }
    }

    private fun showCreateFolderDialog() {
        val input = EditText(this).apply { hint = "Folder name" }
        AlertDialog.Builder(this)
            .setTitle("New Folder")
            .setView(input)
            .setPositiveButton("Create") { _, _ ->
                val name = input.text.toString().trim()
                if (name.isNotEmpty()) {
                    val target = if (fmCurrentPath == "/") "/$name" else "${fmCurrentPath.trimEnd('/')}/$name"
                    bgExecutor.execute {
                        val raw = if (fmIsRemote) {
                            NativeBridge.remoteMkdir(
                                fmRemoteHost, fmRemotePort, fmRemoteProto, fmRemoteUser, fmRemotePass, target
                            )
                        } else {
                            NativeBridge.localMkdir(target)
                        }
                        val resp = JSONObject(raw)
                        mainHandler.post {
                            if (resp.optBoolean("ok", false)) {
                                toast("Folder created")
                                refreshFileManager()
                            } else {
                                toast("Error: ${resp.optString("error")}")
                            }
                        }
                    }
                }
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private fun showRenameDialog(oldName: String, oldPath: String) {
        val input = EditText(this).apply { setText(oldName) }
        AlertDialog.Builder(this)
            .setTitle("Rename")
            .setView(input)
            .setPositiveButton("Save") { _, _ ->
                val next = input.text.toString().trim()
                if (next.isNotEmpty() && next != oldName) {
                    val parent = parentVirtualPath(oldPath)
                    val newPath = if (parent == "/") "/$next" else "$parent/$next"
                    bgExecutor.execute {
                        val raw = if (fmIsRemote) {
                            NativeBridge.remoteRename(
                                fmRemoteHost, fmRemotePort, fmRemoteProto, fmRemoteUser, fmRemotePass,
                                oldPath, newPath
                            )
                        } else {
                            NativeBridge.localRename(oldPath, newPath)
                        }
                        val resp = JSONObject(raw)
                        mainHandler.post {
                            if (resp.optBoolean("ok", false)) {
                                toast("Renamed")
                                refreshFileManager()
                            } else {
                                toast("Error: ${resp.optString("error")}")
                            }
                        }
                    }
                }
            }
            .setNegativeButton("Cancel", null)
            .show()
    }

    private fun performDelete(path: String, isDir: Boolean) {
        bgExecutor.execute {
            val raw = if (fmIsRemote) {
                NativeBridge.remoteDelete(
                    fmRemoteHost, fmRemotePort, fmRemoteProto, fmRemoteUser, fmRemotePass, path, isDir
                )
            } else {
                NativeBridge.localDelete(path)
            }
            val resp = JSONObject(raw)
            mainHandler.post {
                if (resp.optBoolean("ok", false)) {
                    toast("Deleted")
                    refreshFileManager()
                } else {
                    toast("Error: ${resp.optString("error")}")
                }
            }
        }
    }

    private fun loadSettingsForm() {
        val cfg = JSONObject(NativeBridge.getConfig()).optJSONObject("data") ?: return
        setDeviceName.setText(cfg.optString("device_name", "Lanvault"))
        setFtpPort.setText(cfg.optInt("ftp_port", 2121).toString())
        setHttpPort.setText(cfg.optInt("http_port", 8080).toString())
        val auth = cfg.optJSONObject("auth")
        setAllowAnon.isChecked = auth?.optBoolean("allow_anonymous", true) ?: true
        setUsername.setText(auth?.optString("username", "lanvault") ?: "lanvault")
        setPassword.setText(auth?.optString("password", "") ?: "")
    }

    private fun saveSettings() {
        val ftpPort = setFtpPort.text.toString().toIntOrNull() ?: 2121
        val httpPort = setHttpPort.text.toString().toIntOrNull() ?: 8080
        val res = JSONObject(
            NativeBridge.saveSettings(
                setDeviceName.text.toString(),
                ftpPort,
                httpPort,
                setAllowAnon.isChecked,
                setUsername.text.toString(),
                setPassword.text.toString()
            )
        )
        if (res.optBoolean("ok", false)) {
            toast("Settings saved")
            refreshServerUi()
        } else {
            toast("Save failed: ${res.optString("error")}")
        }
    }

    private fun updatePermissionBanner() {
        val hasPerm = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            ContextCompat.checkSelfPermission(this, Manifest.permission.WRITE_EXTERNAL_STORAGE) ==
                PackageManager.PERMISSION_GRANTED
        }
        permBanner.visibility = if (hasPerm) View.GONE else View.VISIBLE
    }

    private fun requestStoragePermission() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                val intent = Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION).apply {
                    data = Uri.parse("package:$packageName")
                }
                startActivity(intent)
            } catch (_: Exception) {
                startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
            }
        } else {
            ActivityCompat.requestPermissions(
                this,
                arrayOf(
                    Manifest.permission.READ_EXTERNAL_STORAGE,
                    Manifest.permission.WRITE_EXTERNAL_STORAGE
                ),
                100
            )
        }
    }

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) !=
                PackageManager.PERMISSION_GRANTED
            ) {
                ActivityCompat.requestPermissions(
                    this,
                    arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                    101
                )
            }
        }
    }

    private fun resolveTreeUriToPath(treeUri: Uri): String? {
        return try {
            val docId = DocumentsContract.getTreeDocumentId(treeUri)
            val split = docId.split(":")
            val type = split.firstOrNull() ?: return null
            val rel = split.getOrNull(1) ?: ""
            if (type.equals("primary", ignoreCase = true)) {
                val base = Environment.getExternalStorageDirectory().absolutePath
                if (rel.isEmpty()) base else "$base/$rel"
            } else {
                if (rel.isEmpty()) "/storage/$type" else "/storage/$type/$rel"
            }
        } catch (_: Exception) {
            null
        }
    }

    private fun queryFileName(uri: Uri): String? {
        contentResolver.query(uri, null, null, null, null)?.use { cursor ->
            val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (idx >= 0 && cursor.moveToFirst()) {
                return cursor.getString(idx)
            }
        }
        return uri.lastPathSegment
    }

    private fun parentVirtualPath(path: String): String {
        val trimmed = path.trimEnd('/')
        val idx = trimmed.lastIndexOf('/')
        return if (idx <= 0) "/" else trimmed.substring(0, idx)
    }

    private fun formatSize(bytes: Long): String {
        if (bytes <= 0L) return "0 B"
        val units = arrayOf("B", "KB", "MB", "GB", "TB")
        var v = bytes.toDouble()
        var i = 0
        while (v >= 1024.0 && i < units.size - 1) {
            v /= 1024.0
            i++
        }
        return if (i == 0) "$bytes B" else String.format("%.1f %s", v, units[i])
    }

    private fun copyToClipboard(label: String, value: String) {
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
        cm.setPrimaryClip(ClipData.newPlainText(label, value.trim()))
        toast("Copied $value")
    }

    private fun toast(msg: String) {
        Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
    }
}
