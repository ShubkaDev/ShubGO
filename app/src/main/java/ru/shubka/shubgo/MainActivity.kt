package ru.shubka.shubgo

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import ru.shubka.shubgo.ui.ShubGoApp
import ru.shubka.shubgo.ui.theme.ShubGoTheme

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val bridge = (application as ShubGoApplication).bridge
        setContent {
            ShubGoTheme {
                ShubGoApp(bridge)
            }
        }
    }
}
