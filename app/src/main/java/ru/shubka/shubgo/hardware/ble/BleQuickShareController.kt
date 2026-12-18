package ru.shubka.shubgo.hardware.ble

import android.Manifest
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothManager
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import androidx.core.content.ContextCompat
import ru.shubka.shubgo.core.CoreBridge
import java.util.UUID

/**
 * BLE bridge for protocol #2 (Quick Share): advertises the ShubGO service data
 * on [SERVICE_UUID] and forwards raw nearby advertisements (0xFE2C / 0xFEF3)
 * to the Rust core, which reacts by announcing its mDNS service.
 */
class BleQuickShareController(
    context: Context,
    private val bridge: CoreBridge,
) {
    private val appContext = context.applicationContext
    private val bluetoothManager =
        appContext.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
    private val adapter: BluetoothAdapter?
        get() = bluetoothManager?.adapter
    private val mainHandler = Handler(Looper.getMainLooper())

    private var advertising = false
    private var scanning = false
    private var advertiseCallback: AdvertiseCallback? = null
    private var scanCallback: ScanCallback? = null

    private val advertiseFailed = AdvertiseCallback.ADVERTISE_FAILED_ALREADY_STARTED

    private val advertiserCallback = object : AdvertiseCallback() {
        override fun onStartSuccess(settingsInEffect: AdvertiseSettings) {
            advertising = true
        }

        override fun onStartFailure(errorCode: Int) {
            if (errorCode != advertiseFailed) {
                advertising = false
            }
        }
    }

    private val scannerCallback = object : ScanCallback() {
        override fun onScanResult(callbackType: Int, result: ScanResult) {
            val data = result.scanRecord?.serviceData?.values?.firstOrNull() ?: return
            val address = result.device?.address ?: return
            bridge.notifyBleAdvertisement(address, data)
        }

        override fun onBatchScanResults(results: MutableList<ScanResult>) {
            results.forEach { onScanResult(ScanSettings.CALLBACK_TYPE_ALL_MATCHES, it) }
        }
    }

    fun hasPermissions(): Boolean {
        val needed = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            listOf(Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_ADVERTISE, Manifest.permission.BLUETOOTH_CONNECT)
        } else {
            listOf(Manifest.permission.ACCESS_FINE_LOCATION)
        }
        return needed.all {
            ContextCompat.checkSelfPermission(appContext, it) == PackageManager.PERMISSION_GRANTED
        }
    }

    fun requiredPermissions(): Array<String> =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            arrayOf(
                Manifest.permission.BLUETOOTH_SCAN,
                Manifest.permission.BLUETOOTH_ADVERTISE,
                Manifest.permission.BLUETOOTH_CONNECT,
            )
        } else {
            arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)
        }

    fun start() {
        val btAdapter = adapter ?: return
        if (!btAdapter.isEnabled || !hasPermissions()) return
        startAdvertising(btAdapter)
        startScanning(btAdapter)
    }

    fun stop() {
        val btAdapter = adapter ?: return
        if (advertising) {
            try {
                btAdapter.bluetoothLeAdvertiser?.stopAdvertising(advertiserCallback)
            } catch (_: Throwable) {
            }
        }
        advertising = false
        if (scanning) {
            try {
                btAdapter.bluetoothLeScanner?.stopScan(scannerCallback)
            } catch (_: Throwable) {
            }
        }
        scanning = false
    }

    private fun startAdvertising(btAdapter: BluetoothAdapter) {
        val advertiser = btAdapter.bluetoothLeAdvertiser ?: return
        val payload = bridge.bleServiceData() ?: return
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
            .setConnectable(false)
            .setTimeout(0)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
            .build()
        val data = AdvertiseData.Builder()
            .setIncludeDeviceName(false)
            .addServiceUuid(ParcelUuid(SERVICE_UUID))
            .addServiceData(ParcelUuid(SERVICE_UUID), payload)
            .build()
        try {
            advertiser.startAdvertising(settings, data, advertiserCallback)
            advertising = true
        } catch (_: Throwable) {
        }
    }

    private fun startScanning(btAdapter: BluetoothAdapter) {
        val scanner = btAdapter.bluetoothLeScanner ?: return
        val settings = ScanSettings.Builder()
            .setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY)
            .setCallbackType(ScanSettings.CALLBACK_TYPE_ALL_MATCHES)
            .build()
        val filters = listOf(
            ScanFilter.Builder().setServiceUuid(ParcelUuid(SERVICE_UUID)).build(),
            ScanFilter.Builder().setServiceUuid(ParcelUuid(NEARBY_SERVICE_UUID)).build(),
        )
        try {
            scanner.startScan(filters, settings, scannerCallback)
            scanning = true
        } catch (_: Throwable) {
        }
    }

    companion object {
        /** Service UUID requested by the ShubGO BLE bridge. */
        val SERVICE_UUID: UUID = UUID.fromString("0000fef3-0000-1000-8000-00805f9b34fb")

        /** Quick Share BLE service UUID (0xFE2C). */
        val NEARBY_SERVICE_UUID: UUID = UUID.fromString("0000fe2c-0000-1000-8000-00805f9b34fb")
    }
}
