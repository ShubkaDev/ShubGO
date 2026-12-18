package ru.shubka.shubgo.ui

import android.util.Base64
import androidx.compose.runtime.Composable
import androidx.navigation.NavType
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import androidx.navigation.navArgument
import ru.shubka.shubgo.core.CoreBridge
import ru.shubka.shubgo.ui.screens.HomeScreen
import ru.shubka.shubgo.ui.screens.ReceiveScreen
import ru.shubka.shubgo.ui.screens.SendTargetScreen
import ru.shubka.shubgo.ui.screens.ViewerScreen

private fun encodePath(path: String): String =
    Base64.encodeToString(path.toByteArray(Charsets.UTF_8), Base64.URL_SAFE or Base64.NO_WRAP)

private fun decodePath(arg: String): String =
    String(Base64.decode(arg, Base64.URL_SAFE or Base64.NO_WRAP), Charsets.UTF_8)

@Composable
fun ShubGoApp(bridge: CoreBridge) {
    val navController = rememberNavController()
    val openFile: (String) -> Unit = { path ->
        navController.navigate("viewer/${encodePath(path)}")
    }

    NavHost(navController = navController, startDestination = "home") {
        composable("home") {
            HomeScreen(
                bridge = bridge,
                onSend = { navController.navigate("send_target") },
                onReceive = { navController.navigate("receive") },
                onOpenFile = openFile,
            )
        }
        composable("send_target") {
            SendTargetScreen(
                bridge = bridge,
                onBack = { navController.popBackStack() },
            )
        }
        composable("receive") {
            ReceiveScreen(
                bridge = bridge,
                onBack = { navController.popBackStack() },
                onOpenFile = openFile,
            )
        }
        composable(
            route = "viewer/{path}",
            arguments = listOf(navArgument("path") { type = NavType.StringType }),
        ) { entry ->
            val encoded = entry.arguments?.getString("path").orEmpty()
            ViewerScreen(
                bridge = bridge,
                path = decodePath(encoded),
                onBack = { navController.popBackStack() },
            )
        }
    }
}
