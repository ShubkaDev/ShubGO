package ru.shubka.shubgo.ui.screens

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import ru.shubka.shubgo.core.CoreBridge
import ru.shubka.shubgo.core.ffi.QrKind
import ru.shubka.shubgo.core.ffi.QrScanResult
import ru.shubka.shubgo.hardware.ble.BleQuickShareController
import ru.shubka.shubgo.hardware.wifi.DirectWifiController
import ru.shubka.shubgo.qr.QrScannerPreview
import ru.shubka.shubgo.ui.ErrorCard
import ru.shubka.shubgo.ui.PinCodeCard
import ru.shubka.shubgo.ui.SmoothProgressBar
import ru.shubka.shubgo.ui.StatusPill
import ru.shubka.shubgo.ui.formatBytes

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ReceiveScreen(
    bridge: CoreBridge,
    onBack: () -> Unit,
    onOpenFile: (String) -> Unit = {},
) {
    val context = LocalContext.current
    val wifiController = remember { DirectWifiController(context) }
    val bleController = remember { BleQuickShareController(context, bridge) }

    val state by bridge.state.collectAsStateWithLifecycle()
    val error by bridge.lastError.collectAsStateWithLifecycle()
    val progress by bridge.progress.collectAsStateWithLifecycle()
    val filesReady by bridge.filesReady.collectAsStateWithLifecycle()
    val pin by bridge.pin.collectAsStateWithLifecycle()

    var lastScan by remember { mutableStateOf<QrScanResult?>(null) }
    var lastHandled by remember { mutableStateOf<String?>(null) }
    var localError by remember { mutableStateOf<String?>(null) }

    val wifiPermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { }

    val blePermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { result ->
        if (result.values.all { it }) {
            bleController.start()
        }
    }

    fun handleRawQr(raw: String) {
        if (raw == lastHandled) return
        lastHandled = raw
        val parsed = bridge.scanQrPayload(raw) ?: return
        lastScan = parsed
        localError = null
        when (parsed.kind) {
            QrKind.SHUB_GO_SMART_LINK -> {
                val ssid = parsed.ssid
                val pass = parsed.pass
                if (!ssid.isNullOrEmpty() && !pass.isNullOrEmpty()) {
                    wifiController.connectToHotspot(
                        ssid = ssid,
                        passphrase = pass,
                        onConnected = { bridge.startShubgoReceive(raw) },
                        onError = { localError = it },
                    )
                } else {
                    bridge.startShubgoReceive(raw)
                }
            }
            QrKind.QUICK_SHARE -> {
                // The QR token is stored by scanQrPayload; restart the engine so
                // it advertises the token in its mDNS endpoint info.
                bridge.stopSession()
                bridge.startUniversalReceive()
                bleController.start()
            }
        }
    }

    LaunchedEffect(Unit) {
        bridge.startUniversalReceive()
        val wifiNeeded = if (Build.VERSION.SDK_INT >= 33) {
            listOf(Manifest.permission.NEARBY_WIFI_DEVICES)
        } else {
            listOf(Manifest.permission.ACCESS_FINE_LOCATION)
        }
        val wifiMissing = wifiNeeded.filter {
            ContextCompat.checkSelfPermission(context, it) != PackageManager.PERMISSION_GRANTED
        }
        if (wifiMissing.isNotEmpty()) {
            wifiPermissionLauncher.launch(wifiMissing.toTypedArray())
        }
        val bleMissing = bleController.requiredPermissions().filter {
            ContextCompat.checkSelfPermission(context, it) != PackageManager.PERMISSION_GRANTED
        }
        if (bleMissing.isEmpty()) {
            bleController.start()
        } else {
            blePermissionLauncher.launch(bleMissing.toTypedArray())
        }
    }
    DisposableEffect(Unit) {
        onDispose {
            bleController.stop()
            wifiController.disconnect()
            bridge.stopSession()
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Получить файлы") },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Назад")
                    }
                },
            )
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .padding(padding)
                .fillMaxSize()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            StatusPill(state)
            error?.let { msg -> ErrorCard(msg) { bridge.clearError() } }
            localError?.let { msg -> ErrorCard(msg) { localError = null } }

            pin?.let { code ->
                PinCodeCard(
                    pin = code,
                    onAccept = { bridge.respondQuickshare(code.sessionId, true) },
                    onReject = { bridge.respondQuickshare(code.sessionId, false) },
                )
            }

            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(24.dp)),
            ) {
                QrScannerPreview { raw -> handleRawQr(raw) }
            }

            progress?.let { p ->
                val total = p.bytesTotal.toLong().coerceAtLeast(1L)
                val done = p.bytesDone.toLong()
                SmoothProgressBar(
                    progress = done.toFloat() / total.toFloat(),
                    modifier = Modifier.fillMaxWidth(),
                )
                Text(
                    text = "Принято ${done / (1024 * 1024)} из ${total / (1024 * 1024)} МБ",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            filesReady?.let { ready ->
                Card(
                    modifier = Modifier.fillMaxWidth(),
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                ) {
                    Column(
                        modifier = Modifier.padding(14.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Text(
                            text = "Готово: ${ready.files.size} файл(ов)",
                            style = MaterialTheme.typography.titleSmall,
                        )
                        ready.files.take(10).forEach { file ->
                            Text(
                                text = "• ${file.name} · ${formatBytes(file.size)}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.clickable { onOpenFile(file.path) },
                            )
                        }
                    }
                }
            }

            lastScan?.let { scan ->
                Text(
                    text = "Распознано: ${scan.summary}",
                    style = MaterialTheme.typography.bodyMedium,
                )
                if (scan.kind == QrKind.QUICK_SHARE) {
                    Text(
                        text = "Ожидаем отправителя Quick Share рядом…",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
    }
}
