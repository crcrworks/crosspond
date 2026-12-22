package sh.zeron.android.ui

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.view.HapticFeedbackConstants
import android.view.Surface
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.suspendCancellableCoroutine
import sh.zeron.android.core.PairingCode
import sh.zeron.android.design.ZIcons
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

/**
 * Pair with a host by scanning the QR code its Settings → Devices shows
 * (issue #978, the Android half of iOS `PairingScannerController`): the code
 * carries exactly the pairing string, so a scan is the paste path with the
 * camera for a pasteboard.
 *
 * Scanning never keeps anything on its own: a valid code is handed back to
 * the pairing sheet prefilled, where the probe, host approval and pin check
 * run exactly as a paste. The manual string stays one tap away whether the
 * camera is granted, denied or absent.
 */
@Composable
fun PairingScannerScreen(
    onClose: () -> Unit,
    onManual: () -> Unit,
    onScanned: (String) -> Unit,
    simulatedCode: String? = null,
) {
    val context = LocalContext.current
    val view = LocalView.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val mainHandler = remember { Handler(Looper.getMainLooper()) }
    val hasCamera = remember { context.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY) }
    var granted by remember {
        mutableStateOf(ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED)
    }
    var requesting by remember { mutableStateOf(false) }
    var asked by remember { mutableStateOf(false) }
    var cameraFailed by remember { mutableStateOf(false) }
    var status by remember { mutableStateOf<String?>(null) }
    var lastRejected by remember { mutableStateOf<String?>(null) }
    var accepted by remember { mutableStateOf(false) }
    val onScannedState = rememberUpdatedState(onScanned)

    BackHandler { onClose() }

    val permissionLauncher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        requesting = false
        asked = true
        granted = ok
    }

    // Ask while the scanner is up (a prompt on a screen that explains itself).
    LaunchedEffect(hasCamera, simulatedCode) {
        if (!hasCamera || simulatedCode != null) return@LaunchedEffect
        if (!granted && !asked) {
            asked = true
            requesting = true
            permissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    // Back from Settings with the camera now allowed: the panel gives way to
    // the scanner instead of asking for a relaunch.
    DisposableEffect(lifecycle, hasCamera) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME && hasCamera && simulatedCode == null) {
                val now = ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED
                if (now != granted) {
                    granted = now
                    if (now) asked = false
                }
            }
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }

    val analyzer = remember {
        QrAnalyzer(
            onPairing = { pairing ->
                mainHandler.post {
                    if (!accepted) {
                        accepted = true
                        status = null
                        view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                        onScannedState.value(pairing)
                    }
                }
            },
            onInvalid = { raw ->
                mainHandler.post {
                    if (!accepted) {
                        status = "That code isn't a Crosspond pairing code."
                        if (lastRejected != raw) {
                            lastRejected = raw
                            view.performHapticFeedback(HapticFeedbackConstants.REJECT)
                        }
                    }
                }
            },
        )
    }
    DisposableEffect(analyzer) {
        onDispose { analyzer.cancel() }
    }

    // Debug rigs cannot scan: `--es scan-code` behaves as a code just read.
    LaunchedEffect(simulatedCode) {
        val raw = simulatedCode ?: return@LaunchedEffect
        if (!accepted) {
            val pairing = PairingCode.fromQr(raw)
            if (pairing != null) {
                accepted = true
                view.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                onScannedState.value(pairing)
            } else {
                status = "That code isn't a Crosspond pairing code."
                view.performHapticFeedback(HapticFeedbackConstants.REJECT)
            }
        }
    }

    val cameraActive = hasCamera && simulatedCode == null && granted && !requesting && !cameraFailed

    Box(Modifier.fillMaxSize().background(Color.Black)) {
        Column(
            Modifier.fillMaxSize().statusBarsPadding().navigationBarsPadding(),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Box(Modifier.fillMaxWidth().padding(start = 24.dp, end = 16.dp, top = 8.dp)) {
                Column(Modifier.fillMaxWidth().padding(end = 48.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        "Scan Pairing Code",
                        style = MaterialTheme.typography.headlineMediumEmphasized,
                        color = Color.White,
                        textAlign = TextAlign.Center,
                    )
                    Spacer(Modifier.height(8.dp))
                    Text(
                        "Point the camera at the QR code on your computer, in Settings → Devices → Direct sync.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = Color.White.copy(alpha = 0.72f),
                        textAlign = TextAlign.Center,
                    )
                }
                TonalCircleButton(
                    ZIcons.Close,
                    "Close",
                    onClick = onClose,
                    modifier = Modifier.align(Alignment.TopEnd),
                    container = Color.White.copy(alpha = 0.16f),
                    content = Color.White,
                )
            }

            Box(
                Modifier.weight(1f).fillMaxWidth(),
                contentAlignment = Alignment.Center,
            ) {
                if (cameraActive) {
                    Box(
                        Modifier
                            .padding(horizontal = 36.dp)
                            .widthIn(max = 320.dp)
                            .fillMaxWidth()
                            .aspectRatio(1f),
                    ) {
                        CameraPreview(
                            analyzer = analyzer,
                            onFailed = { mainHandler.post { cameraFailed = true } },
                            modifier = Modifier.fillMaxSize().clip(RoundedCornerShape(22.dp)),
                        )
                        ViewfinderCorners(Modifier.fillMaxSize())
                    }
                } else {
                    CameraPanel(
                        hasCamera = hasCamera,
                        simulated = simulatedCode != null,
                        granted = granted,
                        onOpenSettings = { openAppSettings(context) },
                    )
                }
            }

            status?.let { message ->
                Text(
                    message,
                    style = MaterialTheme.typography.bodyMedium,
                    color = Color(0xFFFF736B),
                    textAlign = TextAlign.Center,
                    modifier = Modifier.padding(horizontal = 24.dp, vertical = 8.dp),
                )
            }
            OutlinedButton(
                onClick = onManual,
                modifier = Modifier.fillMaxWidth().padding(horizontal = 24.dp, vertical = 16.dp),
                border = BorderStroke(1.dp, Color.White.copy(alpha = 0.4f)),
                colors = ButtonDefaults.outlinedButtonColors(contentColor = Color.White),
            ) {
                Text("Enter the Code Instead", style = MaterialTheme.typography.titleSmall)
            }
        }
    }
}

/** The four corner marks around the code's square, as on iOS's viewfinder. */
@Composable
private fun ViewfinderCorners(modifier: Modifier = Modifier) {
    Canvas(modifier) {
        val side = minOf(size.width, size.height)
        val length = side * 0.14f
        val stroke = 3.dp.toPx()
        val color = Color.White.copy(alpha = 0.9f)
        fun corner(x: Float, y: Float, dx: Float, dy: Float) {
            drawLine(color, Offset(x + dx * length, y), Offset(x, y), strokeWidth = stroke, cap = StrokeCap.Round)
            drawLine(color, Offset(x, y), Offset(x, y + dy * length), strokeWidth = stroke, cap = StrokeCap.Round)
        }
        corner(0f, 0f, 1f, 1f)
        corner(side, 0f, -1f, 1f)
        corner(0f, side, 1f, -1f)
        corner(side, side, -1f, -1f)
    }
}

@Composable
private fun CameraPanel(
    hasCamera: Boolean,
    simulated: Boolean,
    granted: Boolean,
    onOpenSettings: () -> Unit,
) {
    val title = when {
        simulated -> "Reading the Code…"
        !hasCamera -> "Can't Scan Here"
        !granted -> "Camera Access Is Off"
        else -> "Starting the Camera…"
    }
    val body = when {
        simulated -> "The pairing code is being handed to the pairing sheet."
        !hasCamera -> "This device has no camera to scan with. Enter the pairing string from your computer instead."
        !granted -> "Scanning a pairing code uses the camera. Allow camera access for Zeron in Settings, or enter the pairing string instead."
        else -> "The camera starts as soon as the system allows it."
    }
    Column(
        Modifier.padding(horizontal = 32.dp).widthIn(max = 340.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        androidx.compose.material3.Icon(
            androidx.compose.ui.res.painterResource(ZIcons.Camera),
            contentDescription = null,
            tint = Color.White.copy(alpha = 0.8f),
            modifier = Modifier.size(36.dp),
        )
        Text(
            title,
            style = MaterialTheme.typography.titleLargeEmphasized,
            color = Color.White,
            textAlign = TextAlign.Center,
        )
        Text(
            body,
            style = MaterialTheme.typography.bodyMedium,
            color = Color.White.copy(alpha = 0.72f),
            textAlign = TextAlign.Center,
        )
        if (hasCamera && !granted && !simulated) {
            OutlinedButton(
                onClick = onOpenSettings,
                border = BorderStroke(1.dp, Color.White.copy(alpha = 0.4f)),
                colors = ButtonDefaults.outlinedButtonColors(contentColor = Color.White),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Open Settings", style = MaterialTheme.typography.titleSmall)
            }
        }
    }
}

@Composable
private fun CameraPreview(
    analyzer: ImageAnalysis.Analyzer,
    onFailed: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val executor = remember { Executors.newSingleThreadExecutor() }
    DisposableEffect(executor) {
        onDispose { executor.shutdown() }
    }
    val previewView = remember {
        PreviewView(context).apply {
            scaleType = PreviewView.ScaleType.FILL_CENTER
            implementationMode = PreviewView.ImplementationMode.COMPATIBLE
        }
    }
    AndroidView(factory = { previewView }, modifier = modifier)
    LaunchedEffect(previewView, lifecycleOwner) {
        val provider = try {
            context.cameraProvider()
        } catch (e: Exception) {
            onFailed()
            return@LaunchedEffect
        }
        val preview = Preview.Builder().build().also { it.setSurfaceProvider(previewView.surfaceProvider) }
        val analysis = ImageAnalysis.Builder()
            .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
            .setTargetRotation(previewView.display?.rotation ?: Surface.ROTATION_0)
            .build()
            .also { it.setAnalyzer(executor, analyzer) }
        try {
            provider.unbindAll()
            provider.bindToLifecycle(lifecycleOwner, CameraSelector.DEFAULT_BACK_CAMERA, preview, analysis)
        } catch (e: Exception) {
            onFailed()
            return@LaunchedEffect
        }
        try {
            awaitCancellation()
        } finally {
            analysis.clearAnalyzer()
            provider.unbindAll()
        }
    }
}

private suspend fun Context.cameraProvider(): ProcessCameraProvider = suspendCancellableCoroutine { cont ->
    val future = ProcessCameraProvider.getInstance(this)
    future.addListener({
        if (!cont.isActive) return@addListener
        try {
            cont.resume(future.get())
        } catch (e: Exception) {
            cont.resumeWithException(e)
        }
    }, ContextCompat.getMainExecutor(this))
}

private fun openAppSettings(context: android.content.Context) {
    val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null))
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    runCatching { context.startActivity(intent) }
}

/**
 * Reads QR codes off the camera's luminance plane. Validation runs off the
 * main thread; a valid code stops the analyzer, while an invalid one stays up
 * and names itself once.
 */
private class QrAnalyzer(
    private val onPairing: (String) -> Unit,
    private val onInvalid: (String) -> Unit,
) : ImageAnalysis.Analyzer {
    private val done = AtomicBoolean(false)
    private var lastSeen: String? = null

    fun cancel() {
        done.set(true)
    }

    override fun analyze(image: ImageProxy) {
        try {
            if (done.get()) return
            val raw = decode(image) ?: return
            if (raw == lastSeen) return
            lastSeen = raw
            val pairing = PairingCode.fromQr(raw)
            if (pairing == null) {
                onInvalid(raw)
            } else if (done.compareAndSet(false, true)) {
                onPairing(pairing)
            }
        } catch (_: Exception) {
            // A frame without a code is normal; the next frame is tried.
        } finally {
            image.close()
        }
    }

    private fun decode(image: ImageProxy): String? {
        val plane = image.planes.firstOrNull() ?: return null
        val width = image.width
        val height = image.height
        if (width <= 0 || height <= 0) return null
        val buffer = plane.buffer
        val rowStride = plane.rowStride
        val pixelStride = plane.pixelStride
        val y = ByteArray(width * height)
        if (pixelStride == 1 && rowStride == width) {
            buffer.rewind()
            buffer.get(y, 0, y.size)
        } else {
            for (row in 0 until height) {
                val base = row * rowStride
                for (col in 0 until width) {
                    y[row * width + col] = buffer.get(base + col * pixelStride)
                }
            }
        }
        return QrDecoder.decodeLuminance(y, width, height, image.imageInfo.rotationDegrees)
    }
}
