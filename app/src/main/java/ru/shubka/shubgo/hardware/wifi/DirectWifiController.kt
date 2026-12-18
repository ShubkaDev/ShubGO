package ru.shubka.shubgo.hardware.wifi

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.SoftApConfiguration
import android.net.wifi.WifiManager
import android.net.wifi.WifiNetworkSpecifier
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.net.Inet4Address
import java.net.NetworkInterface
import java.util.concurrent.Executor

/**
 * Physical link for protocol #1: a programmatic 5 GHz hotspot on the sender
 * (LocalOnlyHotspot) and a WifiNetworkSpecifier join on the receiver once the
 * ShubGO QR code is scanned.
 */
data class HotspotInfo(
    val ssid: String,
    val passphrase: String,
    val hostIp: String,
)

class DirectWifiController(context: Context) {
    private val appContext = context.applicationContext
    private val wifiManager = appContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
    private val connectivityManager =
        appContext.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
    private val mainHandler = Handler(Looper.getMainLooper())
    private val mainExecutor = Executor { command -> mainHandler.post(command) }

    private var reservation: WifiManager.LocalOnlyHotspotReservation? = null
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private var boundNetwork: Network? = null

    /**
     * Starts a LocalOnlyHotspot. The public SDK surface does not expose a
     * band setter for the local hotspot, so the system picks the best channel;
     * the receiver joins via WifiNetworkSpecifier, which selects the 5 GHz
     * BSS when the band is available.
     */
    fun startHotspot(onReady: (HotspotInfo) -> Unit, onError: (String) -> Unit) {
        stopHotspot()
        startHotspotInternal(prefer5G = true, onReady = onReady, onError = onError)
    }

    private fun startHotspotInternal(
        prefer5G: Boolean,
        onReady: (HotspotInfo) -> Unit,
        onError: (String) -> Unit,
    ) {
        val callback = object : WifiManager.LocalOnlyHotspotCallback() {
            override fun onStarted(res: WifiManager.LocalOnlyHotspotReservation) {
                reservation = res
                val (ssid, passphrase) = readCredentials(res)
                val info = HotspotInfo(ssid = ssid, passphrase = passphrase, hostIp = resolveHotspotIp())
                mainHandler.post { onReady(info) }
            }

            override fun onStopped() = Unit

            override fun onFailed(reason: Int) {
                if (prefer5G && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    // Some devices report ERROR_NO_CHANNEL on the first attempt;
                    // retry once with the system default configuration.
                    startHotspotInternal(false, onReady, onError)
                } else {
                    mainHandler.post {
                        onError("Не удалось запустить точку доступа (код ошибки $reason)")
                    }
                }
            }
        }

        try {
            wifiManager.startLocalOnlyHotspot(callback, mainHandler)
        } catch (t: Throwable) {
            if (prefer5G) {
                startHotspotInternal(false, onReady, onError)
            } else {
                mainHandler.post { onError(t.message ?: "Ошибка запуска точки доступа") }
            }
        }
    }

    private fun readCredentials(
        res: WifiManager.LocalOnlyHotspotReservation,
    ): Pair<String, String> {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val softAp = res.softApConfiguration
            val ssid = softAp?.ssid ?: ""
            val pass = softAp?.passphrase ?: ""
            if (ssid.isNotEmpty()) return ssid to pass
        }
        @Suppress("DEPRECATION")
        val legacy = res.wifiConfiguration
        val ssid = legacy?.SSID?.trim('"') ?: ""
        val pass = legacy?.preSharedKey ?: ""
        return ssid to pass
    }

    fun stopHotspot() {
        try {
            reservation?.close()
        } catch (_: Throwable) {
        }
        reservation = null
    }

    /**
     * Joins the sender's hotspot by SSID + passphrase using WifiNetworkSpecifier.
     * On success the whole process (including Rust sockets) is bound to that network.
     */
    fun connectToHotspot(
        ssid: String,
        passphrase: String,
        onConnected: () -> Unit,
        onError: (String) -> Unit,
    ) {
        disconnect()
        try {
            val specifierBuilder = WifiNetworkSpecifier.Builder().setSsid(ssid)
            if (passphrase.isNotEmpty()) {
                specifierBuilder.setWpa2Passphrase(passphrase)
            }
            val request = NetworkRequest.Builder()
                .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .setNetworkSpecifier(specifierBuilder.build())
                .build()

            val callback = object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) {
                    boundNetwork = network
                    connectivityManager.bindProcessToNetwork(network)
                    mainHandler.post { onConnected() }
                }

                override fun onUnavailable() {
                    mainHandler.post {
                        onError("Не удалось подключиться к точке доступа отправителя")
                    }
                }

                override fun onLost(network: Network) {
                    if (boundNetwork == network) {
                        connectivityManager.bindProcessToNetwork(null)
                        boundNetwork = null
                    }
                }
            }
            networkCallback = callback
            connectivityManager.requestNetwork(request, callback, 30_000)
        } catch (t: Throwable) {
            networkCallback = null
            mainHandler.post { onError(t.message ?: "Ошибка подключения к Wi-Fi") }
        }
    }

    fun disconnect() {
        networkCallback?.let {
            try {
                connectivityManager.unregisterNetworkCallback(it)
            } catch (_: Throwable) {
            }
        }
        networkCallback = null
        if (boundNetwork != null) {
            try {
                connectivityManager.bindProcessToNetwork(null)
            } catch (_: Throwable) {
            }
            boundNetwork = null
        }
    }

    /** IPv4 address of the current Wi-Fi client connection, if any. */
    fun currentWifiIp(): String? {
        try {
            val network = connectivityManager.activeNetwork ?: return null
            val props = connectivityManager.getLinkProperties(network) ?: return null
            for (link in props.linkAddresses) {
                val addr = link.address
                if (addr is Inet4Address && !addr.isLoopbackAddress) {
                    return addr.hostAddress
                }
            }
        } catch (_: Throwable) {
        }
        return null
    }

    private fun resolveHotspotIp(): String {
        val connectedIp = currentWifiIp()
        var fallback: String? = null
        try {
            for (iface in NetworkInterface.getNetworkInterfaces()) {
                if (!iface.isUp || iface.isLoopback) continue
                val name = iface.name.lowercase()
                val looksLikeAp = name.startsWith("ap") ||
                    name.startsWith("swlan") ||
                    name.startsWith("wlan") ||
                    name.startsWith("softap")
                if (!looksLikeAp) continue
                for (addr in iface.inetAddresses) {
                    if (addr is Inet4Address && addr.isSiteLocalAddress) {
                        val ip = addr.hostAddress ?: continue
                        if (ip == connectedIp) continue
                        if (ip.startsWith("192.168.49.") || ip.startsWith("192.168.43.")) {
                            return ip
                        }
                        if (fallback == null) fallback = ip
                    }
                }
            }
        } catch (_: Throwable) {
        }
        return fallback ?: "192.168.49.1"
    }
}
