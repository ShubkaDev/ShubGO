package ru.shubka.shubgo.ui.theme

import android.os.Build
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext

private val ShubGoDarkColors = darkColorScheme(
    primary = Color(0xFF5B8CFF),
    onPrimary = Color.White,
    primaryContainer = Color(0xFF22305E),
    onPrimaryContainer = Color(0xFFDCE4FF),
    secondary = Color(0xFF36D6A4),
    onSecondary = Color(0xFF04271C),
    background = Color(0xFF0B1020),
    onBackground = Color(0xFFE8ECF7),
    surface = Color(0xFF141B31),
    onSurface = Color(0xFFE8ECF7),
    surfaceVariant = Color(0xFF1E2745),
    onSurfaceVariant = Color(0xFFA7B0CC),
    error = Color(0xFFFF6B6B),
)

private val ShubGoLightColors = lightColorScheme(
    primary = Color(0xFF2F5BD3),
    onPrimary = Color.White,
    secondary = Color(0xFF12856A),
    background = Color(0xFFF5F7FF),
    surface = Color(0xFFFFFFFF),
)

@Composable
fun ShubGoTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    dynamicColor: Boolean = true,
    content: @Composable () -> Unit,
) {
    val colorScheme = when {
        dynamicColor && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S -> {
            val context = LocalContext.current
            if (darkTheme) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        }
        darkTheme -> ShubGoDarkColors
        else -> ShubGoLightColors
    }

    MaterialTheme(
        colorScheme = colorScheme,
        typography = Typography(),
        content = content,
    )
}
