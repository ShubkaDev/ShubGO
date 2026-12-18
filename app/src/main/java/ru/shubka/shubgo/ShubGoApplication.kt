package ru.shubka.shubgo

import android.app.Application
import android.os.Build
import coil.Coil
import coil.ImageLoader
import coil.decode.GifDecoder
import coil.decode.SvgDecoder
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import ru.shubka.shubgo.core.CoreBridge
import ru.shubka.shubgo.service.ShubGoTransferService

class ShubGoApplication : Application() {
    val bridge: CoreBridge by lazy { CoreBridge(this) }

    private val appScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    override fun onCreate() {
        super.onCreate()
        ShubGoTransferService.ensureChannel(this)
        // Coil with GIF and SVG decoders for the built-in media viewer.
        Coil.setImageLoader(
            ImageLoader.Builder(this)
                .components {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                        add(GifDecoder.Factory())
                    }
                    add(SvgDecoder.Factory())
                }
                .crossfade(true)
                .build(),
        )
        appScope.launch {
            bridge.state.collect { state ->
                ShubGoTransferService.sync(this@ShubGoApplication, state)
            }
        }
    }
}
