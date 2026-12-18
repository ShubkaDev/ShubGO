package ru.shubka.shubgo.ui.screens

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.AttachFile
import androidx.compose.material.icons.filled.QrCode2
import androidx.compose.material.icons.filled.Sensors
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import ru.shubka.shubgo.core.CoreBridge
import ru.shubka.shubgo.core.ffi.NearbyDevice
import ru.shubka.shubgo.core.ffi.SessionState
import ru.shubka.shubgo.files.FileStaging
import ru.shubka.shubgo.hardware.ble.BleQuickShareController
import ru.shubka.shubgo.hardware.wifi.DirectWifiController
import ru.shubka.shubgo.hardware.wifi.HotspotInfo
import ru.shubka.shubgo.ui.ActionCard
import ru.shubka.shubgo.ui.DeviceRadar
import ru.shubka.shubgo.ui.ErrorCard
import ru.shubka.shubgo.ui.PinCodeCard
import ru.shubka.shubgo.ui.QrCodeImage
import ru.shubka.shubgo.ui.SmoothProgressBar
import ru.shubka.shubgo.ui.StatusPill
import java.io.File
import kotlin.coroutines.resume

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SendTargetScreen(
    bridge: CoreBridge,
    onBack: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val wifiController = remember { DirectWifiController(context) }
    val bleController = remember { BleQuickShareController(context, bridge) }

    var files by remember { mutableStateOf<List<String>>(emptyList()) }
    var picking by remember { mutableStateOf(false) }
    var localError by remember { mutableStateOf<String?>(null) }
    var hotspotBusy by remember { mutableStateOf(false) }

    val state by bridge.state.collectAsStateWithLifecycle()
    val qr by bridge.qr.collectAsStateWithLifecycle()
    val devices by bridge.devices.collectAsStateWithLifecycle()
    val error by bridge.lastError.collectAsStateWithLifecycle()
    val progress by bridge.progress.collectAsStateWithLifecycle()
    val pin by bridge.pin.collectAsStateWithLifecycle()

    val picker = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenMultipleDocuments(),
    ) { uris ->
        if (uris.isNotEmpty()) {
            picking = true
            scope.launch {
                files = withContext(Dispatchers.IO) { FileStaging.stage(context, uris) }
                picking = false
            }
        }
    }

    fun startSendingViaHotspot() {
        if (files.isEmpty()) {
            localError = "Сначала выберите файлы"
            return
        }
        hotspotBusy = true
        localError = null
        scope.launch {
            val info = suspendCancellableCoroutine<HotspotInfo?> { cont ->
                wifiController.startHotspot(
                    onReady = { if (cont.isActive) cont.resume(it) },
                    onError = { if (cont.isActive) cont.resume(null) },
                )
            }
            if (info != null && info.ssid.isNotEmpty()) {
                bridge.updateNetworkInfo(info.hostIp, info.ssid, info.passphrase)
            } else {
                // Hotspot is unavailable: share over the current Wi-Fi network.
                val ip = wifiController.currentWifiIp() ?: "192.168.49.1"
                bridge.updateNetworkInfo(ip, "", "")
            }
            bridge.startShubgoOrWebSend(files)
            hotspotBusy = false
        }
    }

    var pendingWifiAction by remember { mutableStateOf(false) }
    val wifiPermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { result ->
        if (pendingWifiAction) {
            pendingWifiAction = false
            if (result.values.all { it }) {
                startSendingViaHotspot()
            } else {
                localError = "Нужно разрешение Wi-Fi / геолокации для запуска точки доступа 5 ГГц"
            }
        }
    }

    fun requestWifiThenStart() {
        val needed = if (Build.VERSION.SDK_INT >= 33) {
            listOf(Manifest.permission.NEARBY_WIFI_DEVICES)
        } else {
            listOf(Manifest.permission.ACCESS_FINE_LOCATION)
        }
        val missing = needed.filter {
            ContextCompat.checkSelfPermission(context, it) != PackageManager.PERMISSION_GRANTED
        }
        if (missing.isEmpty()) {
            startSendingViaHotspot()
        } else {
            pendingWifiAction = true
            wifiPermissionLauncher.launch(missing.toTypedArray())
        }
    }

    fun startQuickShareRadar() {
        localError = null
        bridge.startQuickshareRadar()
        bleController.start()
    }

    var pendingBleAction by remember { mutableStateOf(false) }
    val blePermissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { result ->
        if (pendingBleAction) {
            pendingBleAction = false
            if (result.values.all { it }) {
                startQuickShareRadar()
            } else {
                localError = "Нужны разрешения Bluetooth для поиска устройств Quick Share"
            }
        }
    }

    fun requestBleThenRadar() {
        if (files.isEmpty()) {
            localError = "Сначала выберите файлы"
            return
        }
        val missing = bleController.requiredPermissions().filter {
            ContextCompat.checkSelfPermission(context, it) != PackageManager.PERMISSION_GRANTED
        }
        if (missing.isEmpty()) {
            startQuickShareRadar()
        } else {
            pendingBleAction = true
            blePermissionLauncher.launch(missing.toTypedArray())
        }
    }

    fun sendToDevice(device: NearbyDevice) {
        if (files.isEmpty()) {
            localError = "Сначала выберите файлы"
            return
        }
        localError = null
        bridge.sendQuickshare(device.id, files)
    }

    DisposableEffect(Unit) {
        onDispose {
            bleController.stop()
            wifiController.stopHotspot()
            wifiController.disconnect()
            bridge.stopSession()
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Кому отправить файлы?") },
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
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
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

            OutlinedButton(
                onClick = { picker.launch(arrayOf("*/*")) },
                modifier = Modifier.fillMaxWidth(),
                enabled = !picking,
            ) {
                Icon(Icons.Default.AttachFile, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text(if (files.isEmpty()) "Выбрать файлы" else "Выбрать другие файлы (${files.size})")
            }
            if (picking) {
                LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
            }
            files.take(5).forEach { path ->
                Text(
                    text = File(path).name,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            if (files.size > 5) {
                Text(
                    text = "… и ещё ${files.size - 5}",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            Text(
                text = "Кто будет принимать файлы?",
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
            )

            ActionCard(
                title = "ShubGO или Браузер",
                subtitle = "Один умный QR-код: точка доступа 5 ГГц, приложение ShubGO или любой браузер",
                icon = Icons.Default.QrCode2,
                onClick = { requestWifiThenStart() },
            )

            ActionCard(
                title = "Встроенная Быстрая отправка (Quick Share)",
                subtitle = "Поиск Android и ПК рядом через Bluetooth/Wi-Fi, без QR-кода",
                icon = Icons.Default.Sensors,
                onClick = { requestBleThenRadar() },
            )

            if (hotspotBusy) {
                LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
                Text(
                    text = "Запускаем точку доступа 5 ГГц…",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            progress?.let { p ->
                val total = p.bytesTotal.toLong().coerceAtLeast(1L)
                val done = p.bytesDone.toLong()
                Card(
                    modifier = Modifier.fillMaxWidth(),
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                ) {
                    Column(
                        modifier = Modifier.padding(14.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        SmoothProgressBar(
                            progress = done.toFloat() / total.toFloat(),
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Text(
                            text = "Отправлено ${done / (1024 * 1024)} из ${total / (1024 * 1024)} МБ",
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }
            }

            qr?.let { info ->
                Card(
                    modifier = Modifier.fillMaxWidth(),
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(16.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Text(
                            text = "Наведите камеру ShubGO или обычную камеру",
                            style = MaterialTheme.typography.bodyMedium,
                            textAlign = TextAlign.Center,
                        )
                        QrCodeImage(content = info.url, modifier = Modifier.size(260.dp))
                        Text(
                            text = info.url,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                        )
                    }
                }
            }

            if (state == SessionState.DISCOVERING || devices.isNotEmpty()) {
                Text(
                    text = "Устройства рядом",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                )
                if (devices.isEmpty()) {
                    Text(
                        text = "Ищем устройства Quick Share…",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                DeviceRadar(
                    devices = devices,
                    onDeviceClick = { device -> sendToDevice(device) },
                    modifier = Modifier.align(Alignment.CenterHorizontally),
                )
                devices.forEach { device ->
                    Card(
                        onClick = { sendToDevice(device) },
                        modifier = Modifier.fillMaxWidth(),
                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                    ) {
                        Column(modifier = Modifier.padding(14.dp)) {
                            Text(device.name, fontWeight = FontWeight.SemiBold)
                            Text(
                                text = "${device.deviceType} · ${device.address}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
        }
    }
}
