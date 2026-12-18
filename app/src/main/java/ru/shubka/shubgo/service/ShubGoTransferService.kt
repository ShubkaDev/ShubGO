package ru.shubka.shubgo.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import ru.shubka.shubgo.MainActivity
import ru.shubka.shubgo.R
import ru.shubka.shubgo.ShubGoApplication
import ru.shubka.shubgo.core.ffi.SessionState
import ru.shubka.shubgo.core.ffi.ShubGoEvent

/**
 * Foreground service that keeps the Rust core alive and prevents Android from
 * killing the session in the background (`dataSync|connectedDevice`).
 *
 * While the session is active it holds a [PowerManager.WakeLock]
 * (`PARTIAL_WAKE_LOCK`) and a [WifiManager.WifiLock]
 * (`WIFI_MODE_FULL_HIGH_PERF`), shows a live progress notification with speed
 * and a cancel button.
 */
class ShubGoTransferService : Service() {
    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var startedForeground = false
    private var observing = false

    private var lastBytes = 0L
    private var lastTick = 0L
    private var speedBps = 0L
    private var lastProgress: ShubGoEvent.Progress? = null

    private val bridge get() = (application as ShubGoApplication).bridge

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureChannel(this)
        acquireLocks()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_CANCEL -> {
                bridge.stopSession()
                shutdown()
                return START_NOT_STICKY
            }
            ACTION_STOP -> {
                shutdown()
                return START_NOT_STICKY
            }
        }

        if (!startedForeground) {
            val notification = buildNotification()
            if (!goForeground(notification)) {
                stopSelf()
                return START_NOT_STICKY
            }
            startedForeground = true
        }
        if (!observing) {
            observing = true
            observeSession()
        }
        updateNotification()
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        releaseLocks()
        serviceScope.cancel()
        if (startedForeground) {
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
            startedForeground = false
        }
        super.onDestroy()
    }

    // ------------------------------------------------------------------
    // Session observation -> live notification
    // ------------------------------------------------------------------

    private fun observeSession() {
        serviceScope.launch {
            bridge.state.collectLatest { state ->
                if (state !in ACTIVE_STATES) {
                    shutdown()
                } else {
                    updateNotification()
                }
            }
        }
        serviceScope.launch {
            bridge.progress.collectLatest { progress ->
                lastProgress = progress
                if (progress != null) {
                    updateSpeed(progress)
                }
                updateNotification()
            }
        }
    }

    private fun updateSpeed(progress: ShubGoEvent.Progress) {
        val now = SystemClock.elapsedRealtime()
        val bytes = progress.bytesDone.toLong()
        if (lastTick == 0L || bytes < lastBytes) {
            lastBytes = bytes
            lastTick = now
            return
        }
        val dt = now - lastTick
        if (dt >= 300) {
            val delta = (bytes - lastBytes).coerceAtLeast(0L)
            speedBps = delta * 1000L / dt
            lastBytes = bytes
            lastTick = now
        }
    }

    private fun buildNotification(): Notification {
        val state = bridge.state.value
        val progress = lastProgress ?: bridge.progress.value
        val label = stateLabel(state)

        val percent = progress?.let { p ->
            val total = p.bytesTotal.toLong()
            if (total > 0) ((p.bytesDone.toLong() * 100L) / total).toInt().coerceIn(0, 100) else null
        }
        val speed = formatSpeed(speedBps)
        val text = buildString {
            append(label)
            progress?.fileName?.let { name ->
                append(" · ")
                append(name)
            }
        }
        val subText = buildString {
            if (percent != null) append("$percent%")
            if (speed.isNotEmpty()) {
                if (isNotEmpty()) append(" · ")
                append(speed)
            }
        }.ifEmpty { null }

        val cancelIntent = PendingIntent.getService(
            this,
            REQUEST_CANCEL,
            Intent(this, ShubGoTransferService::class.java).setAction(ACTION_CANCEL),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val openIntent = PendingIntent.getActivity(
            this,
            REQUEST_OPEN,
            Intent(this, MainActivity::class.java).apply {
                addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val builder = NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_shubgo)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(text)
            .setSubText(subText)
            .setOngoing(true)
            .setSilent(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_PROGRESS)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .setContentIntent(openIntent)
            .addAction(0, getString(R.string.service_cancel), cancelIntent)

        if (percent != null && state in TRANSFER_STATES) {
            builder.setProgress(100, percent, false)
        } else {
            builder.setProgress(0, 0, true)
        }
        return builder.build()
    }

    private fun goForeground(notification: Notification): Boolean {
        return try {
            val type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC or
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
            } else {
                0
            }
            ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, type)
            true
        } catch (_: Throwable) {
            false
        }
    }

    private fun updateNotification() {
        if (!startedForeground) return
        try {
            val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            manager.notify(NOTIFICATION_ID, buildNotification())
        } catch (_: Throwable) {
        }
    }

    private fun shutdown() {
        releaseLocks()
        if (startedForeground) {
            try {
                ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
            } catch (_: Throwable) {
            }
            startedForeground = false
        }
        stopSelf()
    }

    // ------------------------------------------------------------------
    // WakeLock + WifiLock for the active session
    // ------------------------------------------------------------------

    private fun acquireLocks() {
        try {
            if (wakeLock == null) {
                val powerManager = getSystemService(Context.POWER_SERVICE) as PowerManager
                wakeLock = powerManager.newWakeLock(
                    PowerManager.PARTIAL_WAKE_LOCK,
                    "$LOCK_TAG:wake",
                ).apply {
                    setReferenceCounted(false)
                    acquire()
                }
            }
        } catch (_: Throwable) {
        }
        try {
            if (wifiLock == null) {
                val wifiManager = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
                @Suppress("DEPRECATION")
                wifiLock = wifiManager.createWifiLock(
                    WifiManager.WIFI_MODE_FULL_HIGH_PERF,
                    "$LOCK_TAG:wifi",
                ).apply {
                    setReferenceCounted(false)
                    acquire()
                }
            }
        } catch (_: Throwable) {
        }
    }

    private fun releaseLocks() {
        try {
            wakeLock?.takeIf { it.isHeld }?.release()
        } catch (_: Throwable) {
        }
        wakeLock = null
        try {
            wifiLock?.takeIf { it.isHeld }?.release()
        } catch (_: Throwable) {
        }
        wifiLock = null
    }

    private fun stateLabel(state: SessionState): String = when (state) {
        SessionState.PREPARING -> "Подготовка…"
        SessionState.ADVERTISING -> "Ожидание получателя"
        SessionState.DISCOVERING -> "Поиск устройств"
        SessionState.CONNECTING -> "Подключение…"
        SessionState.WAITING_FOR_CONFIRMATION -> "Подтверждение на устройстве"
        SessionState.SENDING -> "Отправка файлов"
        SessionState.RECEIVING -> "Приём файлов"
        SessionState.COMPLETED -> "Завершено"
        SessionState.FAILED -> "Ошибка"
        SessionState.CANCELLED -> "Отменено"
        SessionState.IDLE -> "Готово"
    }

    private fun formatSpeed(bps: Long): String = when {
        bps <= 0 -> ""
        bps < 1024 -> "$bps Б/с"
        bps < 1024 * 1024 -> "%.1f КБ/с".format(bps / 1024.0)
        else -> "%.1f МБ/с".format(bps / (1024 * 1024.0))
    }

    companion object {
        const val CHANNEL_ID = "shubgo_transfer"
        const val NOTIFICATION_ID = 1001
        private const val ACTION_START = "ru.shubka.shubgo.action.START"
        private const val ACTION_CANCEL = "ru.shubka.shubgo.action.CANCEL"
        private const val ACTION_STOP = "ru.shubka.shubgo.action.STOP"
        private const val REQUEST_CANCEL = 2
        private const val REQUEST_OPEN = 3
        private const val LOCK_TAG = "ShubGO"

        /** States during which the foreground service, WakeLock and WifiLock are held. */
        val ACTIVE_STATES: Set<SessionState> = setOf(
            SessionState.PREPARING,
            SessionState.ADVERTISING,
            SessionState.DISCOVERING,
            SessionState.CONNECTING,
            SessionState.WAITING_FOR_CONFIRMATION,
            SessionState.SENDING,
            SessionState.RECEIVING,
        )

        private val TRANSFER_STATES: Set<SessionState> =
            setOf(SessionState.SENDING, SessionState.RECEIVING)

        fun ensureChannel(context: Context) {
            val manager = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            if (manager.getNotificationChannel(CHANNEL_ID) == null) {
                val channel = NotificationChannel(
                    CHANNEL_ID,
                    context.getString(R.string.service_channel_name),
                    NotificationManager.IMPORTANCE_LOW,
                ).apply {
                    description = context.getString(R.string.service_channel_description)
                    setShowBadge(false)
                }
                manager.createNotificationChannel(channel)
            }
        }

        /** Starts or stops the foreground service following the session state. */
        fun sync(context: Context, state: SessionState) {
            if (state in ACTIVE_STATES) start(context) else stop(context)
        }

        fun start(context: Context) {
            try {
                val intent = Intent(context, ShubGoTransferService::class.java)
                    .setAction(ACTION_START)
                context.startForegroundService(intent)
            } catch (_: Throwable) {
                // Android 12+ restricts starting foreground services from background.
            }
        }

        fun stop(context: Context) {
            try {
                context.stopService(Intent(context, ShubGoTransferService::class.java))
            } catch (_: Throwable) {
            }
        }
    }
}
