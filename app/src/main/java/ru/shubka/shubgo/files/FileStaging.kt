package ru.shubka.shubgo.files

import android.content.ContentResolver
import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import java.io.File

/**
 * Stage 1: copies picked documents into the app cache so the Rust core receives
 * real filesystem paths. A later stage passes file descriptors / SAF streams
 * directly to avoid copying large files.
 */
object FileStaging {
    fun stage(context: Context, uris: List<Uri>): List<String> {
        if (uris.isEmpty()) return emptyList()
        val dir = File(context.cacheDir, "outgoing").apply {
            deleteRecursively()
            mkdirs()
        }
        val result = ArrayList<String>(uris.size)
        val resolver = context.contentResolver
        uris.forEachIndexed { index, uri ->
            val displayName = queryDisplayName(resolver, uri) ?: "file_$index"
            val safeName = displayName.replace(Regex("[\\\\/:*?\"<>|]"), "_")
            val target = File(dir, "${index}_$safeName")
            resolver.openInputStream(uri)?.use { input ->
                target.outputStream().use { output -> input.copyTo(output) }
            }
            if (target.exists() && target.length() > 0) {
                result.add(target.absolutePath)
            }
        }
        return result
    }

    private fun queryDisplayName(resolver: ContentResolver, uri: Uri): String? {
        return resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) cursor.getString(0) else null
        }
    }
}
