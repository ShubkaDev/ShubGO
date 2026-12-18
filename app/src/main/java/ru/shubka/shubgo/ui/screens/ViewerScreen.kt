package ru.shubka.shubgo.ui.screens

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color as AndroidColor
import android.graphics.pdf.PdfRenderer
import android.media.ExifInterface
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.text.method.LinkMovementMethod
import android.util.LruCache
import android.view.ViewGroup
import android.webkit.WebView
import android.widget.TextView
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.text.HtmlCompat
import androidx.media3.common.MediaItem
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.ui.PlayerView
import coil.compose.AsyncImage
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import ru.shubka.shubgo.core.CoreBridge
import ru.shubka.shubgo.core.ffi.ViewerKind
import ru.shubka.shubgo.core.ffi.ViewerSyntaxSpan
import ru.shubka.shubgo.ui.formatBytes
import java.io.File

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ViewerScreen(
    bridge: CoreBridge,
    path: String,
    onBack: () -> Unit,
) {
    val stack = remember { mutableStateListOf(path) }
    val current = stack.last()
    val kind = remember(current) { bridge.viewerKind(current) ?: ViewerKind.OTHER }

    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    Text(
                        text = File(current).name,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                },
                navigationIcon = {
                    IconButton(onClick = {
                        if (stack.size > 1) stack.removeAt(stack.size - 1) else onBack()
                    }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Назад")
                    }
                },
            )
        },
    ) { padding ->
        Box(
            modifier = Modifier
                .padding(padding)
                .fillMaxSize(),
        ) {
            when (kind) {
                ViewerKind.IMAGE -> ImageViewer(current)
                ViewerKind.VIDEO -> MediaViewer(current, isAudio = false)
                ViewerKind.AUDIO -> MediaViewer(current, isAudio = true)
                ViewerKind.PDF -> PdfViewer(current)
                ViewerKind.CODE -> StreamingTextViewer(bridge, current, highlight = true)
                ViewerKind.TEXT -> StreamingTextViewer(bridge, current, highlight = false)
                ViewerKind.MARKDOWN -> MarkdownViewer(bridge, current)
                ViewerKind.HTML -> HtmlViewer(bridge, current)
                ViewerKind.DOCUMENT, ViewerKind.PRESENTATION -> OfficeDocumentViewer(bridge, current)
                ViewerKind.SPREADSHEET -> SpreadsheetViewer(bridge, current)
                ViewerKind.ARCHIVE -> ArchiveViewer(bridge, current) { extracted -> stack.add(extracted) }
                ViewerKind.OTHER -> UnsupportedViewer(current)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Images: Coil (GIF/SVG via ImageLoader) + pinch-to-zoom + EXIF
// ---------------------------------------------------------------------------

@Composable
private fun ImageViewer(path: String) {
    val context = LocalContext.current
    val file = remember(path) { File(path) }
    var scale by remember { mutableStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    val exif = remember(path) {
        runCatching {
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeFile(path, bounds)
            val info = mutableListOf<String>()
            info += "${bounds.outWidth}×${bounds.outHeight}"
            val e = ExifInterface(path)
            e.getAttribute(ExifInterface.TAG_MODEL)?.takeIf { it.isNotBlank() }?.let { info += it }
            e.getAttribute(ExifInterface.TAG_DATETIME)?.takeIf { it.isNotBlank() }?.let { info += it }
            info.joinToString(" · ")
        }.getOrDefault("")
    }

    Column(modifier = Modifier.fillMaxSize()) {
        Box(
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth()
                .clipToBounds()
                .pointerInput(Unit) {
                    detectTransformGestures { _, pan, zoom, _ ->
                        scale = (scale * zoom).coerceIn(1f, 8f)
                        offset = if (scale <= 1f) Offset.Zero else offset + pan
                    }
                },
            contentAlignment = Alignment.Center,
        ) {
            AsyncImage(
                model = file,
                contentDescription = file.name,
                modifier = Modifier
                    .fillMaxSize()
                    .graphicsLayer(
                        scaleX = scale,
                        scaleY = scale,
                        translationX = offset.x,
                        translationY = offset.y,
                    ),
            )
        }
        if (exif.isNotEmpty()) {
            Text(
                text = exif,
                modifier = Modifier.padding(12.dp),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Audio / Video via AndroidX Media3 ExoPlayer
// ---------------------------------------------------------------------------

@Composable
private fun MediaViewer(path: String, isAudio: Boolean) {
    val context = LocalContext.current
    val player = remember(path) {
        ExoPlayer.Builder(context).build().apply {
            setMediaItem(MediaItem.fromUri(Uri.fromFile(File(path))))
            prepare()
            playWhenReady = true
        }
    }
    DisposableEffect(player) {
        onDispose { player.release() }
    }

    if (!isAudio) {
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { ctx ->
                PlayerView(ctx).apply {
                    this.player = player
                    layoutParams = ViewGroup.LayoutParams(
                        ViewGroup.LayoutParams.MATCH_PARENT,
                        ViewGroup.LayoutParams.MATCH_PARENT,
                    )
                }
            },
            update = { it.player = player },
        )
    } else {
        var playing by remember { mutableStateOf(true) }
        var position by remember { mutableStateOf(0L) }
        var duration by remember { mutableStateOf(0L) }
        LaunchedEffect(player) {
            while (true) {
                position = player.currentPosition.coerceAtLeast(0L)
                duration = player.duration.coerceAtLeast(0L)
                playing = player.isPlaying
                delay(300)
            }
        }
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(24.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            IconButton(
                onClick = {
                    if (player.isPlaying) player.pause() else player.play()
                },
                modifier = Modifier.size(72.dp),
            ) {
                Icon(
                    imageVector = if (playing) Icons.Default.Pause else Icons.Default.PlayArrow,
                    contentDescription = null,
                    modifier = Modifier.size(48.dp),
                )
            }
            Spacer(Modifier.height(16.dp))
            Slider(
                value = position.toFloat(),
                valueRange = 0f..duration.coerceAtLeast(1L).toFloat(),
                onValueChange = { player.seekTo(it.toLong()) },
                modifier = Modifier.fillMaxWidth(),
            )
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                Text(formatTime(position), style = MaterialTheme.typography.bodySmall)
                Text(formatTime(duration), style = MaterialTheme.typography.bodySmall)
            }
        }
    }
}

private fun formatTime(ms: Long): String {
    val totalSec = ms / 1000
    val m = totalSec / 60
    val s = totalSec % 60
    return "%d:%02d".format(m, s)
}

// ---------------------------------------------------------------------------
// PDF via android.graphics.pdf.PdfRenderer with page cache, zoom, navigation
// ---------------------------------------------------------------------------

@Composable
private fun PdfViewer(path: String) {
    val cache = remember(path) { LruCache<Int, Bitmap>(4) }
    var pageCount by remember { mutableStateOf(0) }
    var pageIndex by remember { mutableStateOf(0) }
    var error by remember { mutableStateOf<String?>(null) }
    var scale by remember { mutableStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }

    fun renderPage(renderer: PdfRenderer, index: Int): Bitmap? {
        cache.get(index)?.let { return it }
        return runCatching {
            val page = renderer.openPage(index)
            try {
                val targetWidth = 1240
                val ratio = targetWidth.toFloat() / page.width.toFloat()
                val bmp = Bitmap.createBitmap(
                    targetWidth,
                    (page.height * ratio).toInt().coerceAtLeast(1),
                    Bitmap.Config.ARGB_8888,
                )
                bmp.eraseColor(AndroidColor.WHITE)
                page.render(bmp, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                cache.put(index, bmp)
                bmp
            } finally {
                page.close()
            }
        }.getOrNull()
    }

    // Re-render on page change; renderer is kept open while the screen lives.
    var renderer by remember { mutableStateOf<PdfRenderer?>(null) }
    var pageBitmap by remember { mutableStateOf<Bitmap?>(null) }

    DisposableEffect(path) {
        val pfd = runCatching {
            ParcelFileDescriptor.open(File(path), ParcelFileDescriptor.MODE_READ_ONLY)
        }.getOrNull()
        if (pfd != null) {
            val r = runCatching { PdfRenderer(pfd) }.getOrNull()
            if (r != null) {
                renderer = r
                pageCount = r.pageCount
                pageIndex = 0
                pageBitmap = renderPage(r, 0)
            } else {
                runCatching { pfd.close() }
                error = "Не удалось открыть PDF"
            }
        } else {
            error = "Не удалось открыть файл"
        }
        onDispose {
            cache.evictAll()
            runCatching { renderer?.close() }
            renderer = null
        }
    }

    LaunchedEffect(pageIndex, renderer) {
        val r = renderer ?: return@LaunchedEffect
        withContext(Dispatchers.IO) {
            pageBitmap = renderPage(r, pageIndex)
        }
    }

    Column(modifier = Modifier.fillMaxSize()) {
        error?.let {
            Text(it, modifier = Modifier.padding(16.dp), color = MaterialTheme.colorScheme.error)
            return@Column
        }
        Box(
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth()
                .clipToBounds()
                .pointerInput(Unit) {
                    detectTransformGestures { _, pan, zoom, _ ->
                        scale = (scale * zoom).coerceIn(1f, 6f)
                        offset = if (scale <= 1f) Offset.Zero else offset + pan
                    }
                },
            contentAlignment = Alignment.Center,
        ) {
            pageBitmap?.let { bmp ->
                Image(
                    bitmap = bmp.asImageBitmap(),
                    contentDescription = "Страница ${pageIndex + 1}",
                    modifier = Modifier
                        .fillMaxWidth()
                        .graphicsLayer(
                            scaleX = scale,
                            scaleY = scale,
                            translationX = offset.x,
                            translationY = offset.y,
                        ),
                )
            } ?: CircularProgressIndicator()
        }
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(8.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            OutlinedButton(
                onClick = {
                    if (pageIndex > 0) {
                        pageIndex -= 1
                        scale = 1f
                        offset = Offset.Zero
                    }
                },
                enabled = pageIndex > 0,
            ) { Text("Назад") }
            Text("${pageIndex + 1} / $pageCount", style = MaterialTheme.typography.bodyMedium)
            OutlinedButton(
                onClick = {
                    if (pageIndex < pageCount - 1) {
                        pageIndex += 1
                        scale = 1f
                        offset = Offset.Zero
                    }
                },
                enabled = pageIndex < pageCount - 1,
            ) { Text("Вперёд") }
        }
    }
}

// ---------------------------------------------------------------------------
// Text / Code: streaming windows from Rust + syntect highlighting
// ---------------------------------------------------------------------------

private data class TextChunk(val text: String, val spans: List<ViewerSyntaxSpan>)

@Composable
private fun StreamingTextViewer(bridge: CoreBridge, path: String, highlight: Boolean) {
    val scope = rememberCoroutineScope()
    val chunks = remember(path) { mutableStateListOf<TextChunk>() }
    var nextOffset by remember(path) { mutableStateOf(0UL) }
    var eof by remember(path) { mutableStateOf(false) }
    var loading by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    fun loadNext() {
        if (loading || eof) return
        loading = true
        scope.launch {
            val window = withContext(Dispatchers.IO) {
                bridge.viewerReadText(path, nextOffset, 96u * 1024u)
            }
            if (window == null) {
                error = "Не удалось прочитать файл"
                eof = true
            } else {
                val spans = if (highlight) {
                    withContext(Dispatchers.IO) { bridge.viewerHighlight(path, window.text) }
                } else {
                    emptyList()
                }
                chunks.add(TextChunk(window.text, spans))
                nextOffset = window.nextOffset
                eof = window.eof
            }
            loading = false
        }
    }

    LaunchedEffect(path) {
        loadNext()
    }

    val scroll = rememberScrollState()
    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(scroll)
            .padding(12.dp),
    ) {
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        chunks.forEach { chunk ->
            val annotated = remember(chunk) { buildCodeAnnotated(chunk.text, chunk.spans) }
            Text(
                text = annotated,
                fontFamily = FontFamily.Monospace,
                fontSize = 13.sp,
                lineHeight = 18.sp,
            )
        }
        if (!eof) {
            if (loading) {
                CircularProgressIndicator(modifier = Modifier.padding(12.dp))
            } else {
                Button(onClick = { loadNext() }, modifier = Modifier.padding(12.dp)) {
                    Text("Загрузить ещё")
                }
            }
        }
        if (eof && chunks.size > 1) {
            Text(
                text = "Конец файла",
                modifier = Modifier.padding(12.dp),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

private fun buildCodeAnnotated(text: String, spans: List<ViewerSyntaxSpan>): AnnotatedString =
    buildAnnotatedString {
        append(text)
        for (span in spans) {
            val start = span.start.toInt().coerceIn(0, text.length)
            val end = span.end.toInt().coerceIn(start, text.length)
            if (end <= start) continue
            val argb = 0xFF000000.toInt() or span.color.toInt()
            addStyle(
                SpanStyle(
                    color = Color(argb),
                    fontWeight = if (span.bold) FontWeight.Bold else null,
                    fontStyle = if (span.italic) FontStyle.Italic else null,
                ),
                start = start,
                end = end,
            )
        }
    }

// ---------------------------------------------------------------------------
// Markdown: native TextView rendering of Rust-converted HTML
// ---------------------------------------------------------------------------

@Composable
private fun MarkdownViewer(bridge: CoreBridge, path: String) {
    val html = remember(path) { bridge.viewerMarkdownHtml(path) }
    if (html == null) {
        Text("Не удалось открыть Markdown", modifier = Modifier.padding(16.dp))
        return
    }
    val scroll = rememberScrollState()
    AndroidView(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(scroll),
        factory = { ctx ->
            TextView(ctx).apply {
                textSize = 16f
                setTextColor(0xFFE8ECF7.toInt())
                setLinkTextColor(0xFF7AA7FF.toInt())
                setPadding(24, 24, 24, 24)
                movementMethod = LinkMovementMethod.getInstance()
                setText(HtmlCompat.fromHtml(html, HtmlCompat.FROM_HTML_MODE_COMPACT))
            }
        },
        update = { tv ->
            tv.text = HtmlCompat.fromHtml(html, HtmlCompat.FROM_HTML_MODE_COMPACT)
        },
    )
}

// ---------------------------------------------------------------------------
// HTML: isolated WebView (JavaScript and file access disabled)
// ---------------------------------------------------------------------------

@Composable
private fun HtmlViewer(bridge: CoreBridge, path: String) {
    val html = remember(path) { bridge.viewerHtmlDocument(path) }
    if (html == null) {
        Text("Не удалось открыть HTML", modifier = Modifier.padding(16.dp))
        return
    }
    AndroidView(
        modifier = Modifier.fillMaxSize(),
        factory = { ctx ->
            WebView(ctx).apply {
                settings.javaScriptEnabled = false
                settings.allowFileAccess = false
                settings.allowContentAccess = false
                settings.domStorageEnabled = false
                settings.loadsImagesAutomatically = false
                settings.builtInZoomControls = true
                settings.displayZoomControls = false
                setBackgroundColor(0xFF0B1020.toInt())
                loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
            }
        },
    )
}

// ---------------------------------------------------------------------------
// Office documents: DOCX/PPTX/ODT/ODP/RTF converted to HTML by shubgo_viewer
// (DOC/PPT legacy binary is reported as unsupported).
// ---------------------------------------------------------------------------

@Composable
private fun OfficeDocumentViewer(bridge: CoreBridge, path: String) {
    val html = remember(path) { bridge.viewerDocumentHtml(path) }
    if (html == null) {
        val ext = path.substringAfterLast('.', "").lowercase()
        Text(
            text = "Не удалось открыть документ .$ext",
            modifier = Modifier.padding(16.dp),
        )
        return
    }
    AndroidView(
        modifier = Modifier.fillMaxSize(),
        factory = { ctx ->
            WebView(ctx).apply {
                settings.javaScriptEnabled = false
                settings.allowFileAccess = false
                settings.allowContentAccess = false
                settings.domStorageEnabled = false
                settings.loadsImagesAutomatically = false
                settings.builtInZoomControls = true
                settings.displayZoomControls = false
                setBackgroundColor(0xFF0B1020.toInt())
                loadDataWithBaseURL(null, html, "text/html", "utf-8", null)
            }
        },
    )
}

// ---------------------------------------------------------------------------
// Spreadsheets via calamine: multi-sheet Compose table
// ---------------------------------------------------------------------------

@Composable
private fun SpreadsheetViewer(bridge: CoreBridge, path: String) {
    val sheets = remember(path) { bridge.viewerSheets(path) }
    if (sheets.isNullOrEmpty()) {
        Text("Не удалось открыть таблицу", modifier = Modifier.padding(16.dp))
        return
    }
    var selected by remember(path) { mutableStateOf(0) }
    val currentSheet = sheets[selected.coerceIn(0, sheets.size - 1)]

    Column(modifier = Modifier.fillMaxSize()) {
        Row(
            modifier = Modifier
                .horizontalScroll(rememberScrollState())
                .padding(8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            sheets.forEachIndexed { idx, sheet ->
                FilterChip(
                    selected = idx == selected,
                    onClick = { selected = idx },
                    label = { Text(sheet.name.ifBlank { "Лист ${idx + 1}" }) },
                )
            }
        }
        if (currentSheet.truncated) {
            Text(
                text = "Показаны первые строки и столбцы",
                modifier = Modifier.padding(horizontal = 12.dp),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        val hScroll = rememberScrollState()
        val maxCols = currentSheet.rows.maxOfOrNull { it.size } ?: 0
        LazyColumn(
            modifier = Modifier
                .weight(1f)
                .fillMaxWidth()
                .horizontalScroll(hScroll),
        ) {
            items(currentSheet.rows.size) { rowIndex ->
                val row = currentSheet.rows[rowIndex]
                Row {
                    for (col in 0 until maxCols) {
                        val cell = row.getOrElse(col) { "" }
                        Text(
                            text = cell,
                            modifier = Modifier
                                .width(132.dp)
                                .padding(6.dp),
                            fontSize = 12.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            fontWeight = if (rowIndex == 0) FontWeight.SemiBold else null,
                        )
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Archives: Rust archive list + single-entry extraction for nested viewing
// ---------------------------------------------------------------------------

@Composable
private fun ArchiveViewer(
    bridge: CoreBridge,
    path: String,
    onOpenNested: (String) -> Unit,
) {
    val context = LocalContext.current
    val entries = remember(path) { bridge.viewerArchiveList(path) }
    if (entries == null) {
        Text("Не удалось открыть архив", modifier = Modifier.padding(16.dp))
        return
    }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    Column(modifier = Modifier.fillMaxSize()) {
        error?.let {
            Text(it, modifier = Modifier.padding(12.dp), color = MaterialTheme.colorScheme.error)
        }
        if (busy) {
            CircularProgressIndicator(modifier = Modifier.padding(12.dp))
        }
        LazyColumn(modifier = Modifier.fillMaxSize()) {
            items(entries.filter { !it.isDir }) { entry ->
                Card(
                    onClick = {
                        if (busy) return@Card
                        busy = true
                        error = null
                        scope.launch {
                            val destDir = File(context.cacheDir, "archive_preview").apply { mkdirs() }
                            val extracted = withContext(Dispatchers.IO) {
                                bridge.viewerArchiveExtract(path, entry.index, destDir.absolutePath)
                            }
                            busy = false
                            if (extracted != null) {
                                onOpenNested(extracted)
                            } else {
                                error = "Не удалось извлечь ${entry.name}"
                            }
                        }
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 12.dp, vertical = 4.dp),
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                ) {
                    Row(
                        modifier = Modifier.padding(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            imageVector = Icons.Default.Description,
                            contentDescription = null,
                            tint = MaterialTheme.colorScheme.primary,
                        )
                        Spacer(Modifier.width(12.dp))
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = entry.name.substringAfterLast('/'),
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            if (entry.name.contains('/')) {
                                Text(
                                    text = entry.name.substringBeforeLast('/'),
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                )
                            }
                        }
                        Spacer(Modifier.width(8.dp))
                        Text(
                            text = formatBytes(entry.size),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun UnsupportedViewer(path: String) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(24.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Icon(
            imageVector = Icons.Default.Folder,
            contentDescription = null,
            modifier = Modifier.size(56.dp),
            tint = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Spacer(Modifier.height(12.dp))
        Text("Формат не поддерживается встроенным просмотрщиком", style = MaterialTheme.typography.bodyMedium)
        Spacer(Modifier.height(4.dp))
        Text(
            text = File(path).name,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}
