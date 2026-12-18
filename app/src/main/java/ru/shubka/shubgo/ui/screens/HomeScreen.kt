package ru.shubka.shubgo.ui.screens

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Upload
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import ru.shubka.shubgo.core.CoreBridge
import ru.shubka.shubgo.ui.ActionCard
import ru.shubka.shubgo.ui.ErrorCard
import ru.shubka.shubgo.ui.StatusPill
import ru.shubka.shubgo.ui.formatBytes

@Composable
fun HomeScreen(
    bridge: CoreBridge,
    onSend: () -> Unit,
    onReceive: () -> Unit,
    onOpenFile: (String) -> Unit = {},
) {
    val state by bridge.state.collectAsStateWithLifecycle()
    val error by bridge.lastError.collectAsStateWithLifecycle()
    val coreAvailable by bridge.coreAvailable.collectAsStateWithLifecycle()
    val filesReady by bridge.filesReady.collectAsStateWithLifecycle()

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Spacer(Modifier.height(24.dp))
        Text("ShubGO", style = MaterialTheme.typography.headlineLarge, fontWeight = FontWeight.Bold)
        Text(
            "Сверхбыстрая передача файлов рядом",
            style = MaterialTheme.typography.bodyLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        StatusPill(state)

        if (!coreAvailable) {
            ErrorCard(
                "Нативное Rust-ядро не загружено. Соберите libshubgo_core.so (cargo-ndk) и пересоберите APK.",
                onDismiss = {},
            )
        }
        error?.let { msg -> ErrorCard(msg) { bridge.clearError() } }

        Spacer(Modifier.height(4.dp))
        ActionCard(
            title = "Отправить",
            subtitle = "Выбрать файлы и получателя",
            icon = Icons.Default.Upload,
            onClick = onSend,
        )
        ActionCard(
            title = "Получить",
            subtitle = "QR-сканер и приём Quick Share",
            icon = Icons.Default.Download,
            onClick = onReceive,
        )

        filesReady?.let { ready ->
            Spacer(Modifier.height(8.dp))
            Text(
                text = "Получено файлов: ${ready.files.size}",
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                text = ready.directory,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            ready.files.take(5).forEach { file ->
                Text(
                    text = "${file.name} · ${formatBytes(file.size)}",
                    style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.clickable { onOpenFile(file.path) },
                )
            }
        }
    }
}
