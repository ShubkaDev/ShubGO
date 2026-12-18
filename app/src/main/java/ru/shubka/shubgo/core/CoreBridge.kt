package ru.shubka.shubgo.core

import android.content.Context
import android.os.Build
import android.os.Environment
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import ru.shubka.shubgo.core.ffi.CoreConfig
import ru.shubka.shubgo.core.ffi.CoreException
import ru.shubka.shubgo.core.ffi.NearbyDevice
import ru.shubka.shubgo.core.ffi.QrScanResult
import ru.shubka.shubgo.core.ffi.SessionState
import ru.shubka.shubgo.core.ffi.ShubGoCore
import ru.shubka.shubgo.core.ffi.ShubGoEvent
import ru.shubka.shubgo.core.ffi.ShubGoListener
import ru.shubka.shubgo.core.ffi.ViewerArchiveEntry
import ru.shubka.shubgo.core.ffi.ViewerKind
import ru.shubka.shubgo.core.ffi.ViewerSheet
import ru.shubka.shubgo.core.ffi.ViewerSyntaxSpan
import ru.shubka.shubgo.core.ffi.ViewerTextWindow
import java.io.File

/**
 * Kotlin façade over the UniFFI object [ShubGoCore] (`ru.shubka.shubgo.core.ffi`).
 * Maps Rust callbacks into [StateFlow]s consumed by Compose.
 */
class CoreBridge(context: Context) {
    private val appContext = context.applicationContext

    private val _state = MutableStateFlow(SessionState.IDLE)
    val state: StateFlow<SessionState> = _state.asStateFlow()

    private val _qr = MutableStateFlow<ShubGoEvent.SmartQrCode?>(null)
    val qr: StateFlow<ShubGoEvent.SmartQrCode?> = _qr.asStateFlow()

    private val _devices = MutableStateFlow<List<NearbyDevice>>(emptyList())
    val devices: StateFlow<List<NearbyDevice>> = _devices.asStateFlow()

    private val _pin = MutableStateFlow<ShubGoEvent.PinCode?>(null)
    val pin: StateFlow<ShubGoEvent.PinCode?> = _pin.asStateFlow()

    private val _progress = MutableStateFlow<ShubGoEvent.Progress?>(null)
    val progress: StateFlow<ShubGoEvent.Progress?> = _progress.asStateFlow()

    private val _filesReady = MutableStateFlow<ShubGoEvent.FilesReady?>(null)
    val filesReady: StateFlow<ShubGoEvent.FilesReady?> = _filesReady.asStateFlow()

    private val _qrParsed = MutableStateFlow<ShubGoEvent.QrParsed?>(null)
    val qrParsed: StateFlow<ShubGoEvent.QrParsed?> = _qrParsed.asStateFlow()

    private val _lastError = MutableStateFlow<String?>(null)
    val lastError: StateFlow<String?> = _lastError.asStateFlow()

    private val _coreAvailable = MutableStateFlow(true)
    val coreAvailable: StateFlow<Boolean> = _coreAvailable.asStateFlow()

    private val listener = object : ShubGoListener {
        override fun onEvent(event: ShubGoEvent) {
            when (event) {
                is ShubGoEvent.StateChanged -> _state.value = event.state
                is ShubGoEvent.SmartQrCode -> _qr.value = event
                is ShubGoEvent.DevicesFound -> _devices.value = event.devices
                is ShubGoEvent.DeviceRemoved ->
                    _devices.update { list -> list.filterNot { it.id == event.id } }
                is ShubGoEvent.Progress -> _progress.value = event
                is ShubGoEvent.FilesReady -> _filesReady.value = event
                is ShubGoEvent.PinCode -> _pin.value = event
                is ShubGoEvent.QrParsed -> _qrParsed.value = event
                is ShubGoEvent.Error -> _lastError.value = "${event.code}: ${event.message}"
            }
        }
    }

    private val core: ShubGoCore? = try {
        ShubGoCore(listener, buildConfig())
    } catch (t: Throwable) {
        _coreAvailable.value = false
        _lastError.value = "Нативное ядро не загружено: ${t.message ?: t.javaClass.simpleName}"
        null
    }

    private fun buildConfig(): CoreConfig {
        val downloadsBase = appContext.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS) ?: appContext.filesDir
        val downloadDir = File(downloadsBase, "ShubGO").apply { mkdirs() }
        val model = Build.MODEL?.takeIf { it.isNotBlank() } ?: "Android"
        return CoreConfig(
            deviceName = "ShubGO · $model",
            downloadDir = downloadDir.absolutePath,
            webPort = 8080.toUShort(),
            tcpPort = 9000.toUShort(),
            hostIp = "192.168.49.1",
            hotspotSsid = "",
            hotspotPass = "",
        )
    }

    fun startShubgoOrWebSend(files: List<String>): Boolean = guard {
        _qr.value = null
        _progress.value = null
        core?.startShubgoOrWebSend(files)
    }

    /** Hotspot / shared Wi-Fi parameters reported in the smart QR code. */
    fun updateNetworkInfo(hostIp: String, ssid: String, passphrase: String) {
        try {
            core?.updateNetworkInfo(hostIp, ssid, passphrase)
        } catch (e: CoreException) {
            _lastError.value = e.message
        } catch (t: Throwable) {
            _lastError.value = t.message ?: t.javaClass.simpleName
        }
    }

    /** Protocol #1 receive: pulls files from a scanned ShubGO smart link. */
    fun startShubgoReceive(rawQr: String): Boolean = guard {
        _progress.value = null
        _filesReady.value = null
        core?.startShubgoReceive(rawQr)
    }

    fun startQuickshareRadar(): Boolean = guard {
        _devices.value = emptyList()
        core?.startQuickshareRadar()
    }

    fun startUniversalReceive(): Boolean = guard {
        core?.startUniversalReceive()
    }

    fun stopSession(): Boolean = guard {
        core?.stopSession()
        _qr.value = null
        _devices.value = emptyList()
        _progress.value = null
        _pin.value = null
        _qrParsed.value = null
    }

    fun notifyBleActivity(): Boolean = guard {
        core?.notifyBleActivity()
    }

    /** 24-byte BLE service data payload for the Android advertiser (0xFEF3). */
    fun bleServiceData(): ByteArray? = try {
        core?.bleServiceData()
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    /** Raw BLE advertisement forwarded by [BleQuickShareController]. */
    fun notifyBleAdvertisement(address: String, serviceData: ByteArray): Boolean = guard {
        core?.notifyBleAdvertisement(address, serviceData)
    }

    /** Protocol #2 send to a device discovered by the Quick Share radar. */
    fun sendQuickshare(deviceId: String, files: List<String>): Boolean = guard {
        _progress.value = null
        _lastError.value = null
        core?.sendQuickshare(deviceId, files)
    }

    /** Accepts or rejects an inbound Quick Share transfer (4-digit PIN card). */
    fun respondQuickshare(sessionId: String, accept: Boolean): Boolean = guard {
        core?.respondQuickshare(sessionId, accept)
        _pin.value = null
    }

    fun scanQrPayload(raw: String): QrScanResult? {
        if (core == null) return null
        return try {
            core.scanQrPayload(raw)
        } catch (e: CoreException) {
            _lastError.value = e.message
            null
        } catch (t: Throwable) {
            _lastError.value = t.message ?: t.javaClass.simpleName
            null
        }
    }

    // ------------------------------------------------------------------
    // Universal viewer (shubgo_viewer via UniFFI)
    // ------------------------------------------------------------------

    fun viewerKind(path: String): ViewerKind? = try {
        core?.viewerKind(path)
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    fun viewerReadText(path: String, offset: ULong, maxBytes: UInt): ViewerTextWindow? = try {
        core?.viewerReadText(path, offset, maxBytes)
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    fun viewerReadAllText(path: String, maxBytes: UInt): String? = try {
        core?.viewerReadAllText(path, maxBytes)
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    fun viewerHighlight(path: String, text: String): List<ViewerSyntaxSpan> = try {
        core?.viewerHighlight(path, text) ?: emptyList()
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        emptyList()
    }

    fun viewerMarkdownHtml(path: String): String? = try {
        core?.viewerMarkdownHtml(path)
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    fun viewerHtmlDocument(path: String): String? = try {
        core?.viewerHtmlDocument(path)
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    fun viewerDocumentHtml(path: String): String? = try {
        core?.viewerDocumentHtml(path)
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    fun viewerSheets(path: String): List<ViewerSheet>? = try {
        core?.viewerSheets(path)
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    fun viewerArchiveList(path: String): List<ViewerArchiveEntry>? = try {
        core?.viewerArchiveList(path)
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    fun viewerArchiveExtract(path: String, index: UInt, destDir: String): String? = try {
        core?.viewerArchiveExtract(path, index, destDir)
    } catch (t: Throwable) {
        _lastError.value = t.message ?: t.javaClass.simpleName
        null
    }

    fun clearError() {
        _lastError.value = null
    }

    private inline fun guard(block: () -> Unit): Boolean {
        if (core == null) {
            _lastError.value = "Нативное ядро не загружено (соберите libshubgo_core.so)"
            return false
        }
        return try {
            block()
            true
        } catch (e: CoreException) {
            _lastError.value = e.message
            false
        } catch (t: Throwable) {
            _lastError.value = t.message ?: t.javaClass.simpleName
            false
        }
    }
}
