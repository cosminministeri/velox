package com.velox.remote.ui

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.graphics.RectF
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CameraMetadata
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.media.Image
import android.media.ImageReader
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Size
import android.view.HapticFeedbackConstants
import android.view.Surface
import android.view.TextureView
import android.view.WindowManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size as ComposeSize
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.GlobalHistogramBinarizer
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import com.velox.remote.i18n.tr
import com.velox.remote.ui.theme.AetherActivePillBorder
import com.velox.remote.ui.theme.AetherCardShape
import com.velox.remote.ui.theme.AetherPillShape
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.FluentGlassFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxCtaGradient
import kotlinx.coroutines.delay
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs

private const val DECODE_MIN_INTERVAL_MS = 140L
private const val INVALID_HINT_DURATION_MS = 2600L

/**
 * Full-screen native Camera2 + ZXing offline QR scanner dialog (zero Play Services).
 *
 * Accepts only `velox://` pairing/friend/qr payloads, respects `WindowInsets.safeDrawing`,
 * provides a torch toggle when supported by hardware, and releases all Camera2 / ImageReader /
 * HandlerThread resources deterministically on `ON_STOP` and dismissal.
 */
@Composable
fun QrScannerDialog(
    onQrScanned: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val view = LocalView.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val latestOnQrScanned by rememberUpdatedState(onQrScanned)
    val latestOnDismiss by rememberUpdatedState(onDismiss)
    val latestView by rememberUpdatedState(view)

    var hasCameraPermission by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                PackageManager.PERMISSION_GRANTED,
        )
    }
    var permissionDeniedOnce by remember { mutableStateOf(false) }
    var flashAvailable by remember { mutableStateOf(false) }
    var flashEnabled by remember { mutableStateOf(false) }
    var cameraError by remember { mutableStateOf<String?>(null) }
    var invalidHintCounter by remember { mutableIntStateOf(0) }
    var showInvalidHint by remember { mutableStateOf(false) }

    val textureViewHolder = remember { arrayOfNulls<TextureView>(1) }

    val controller = remember(context) {
        Camera2QrController(
            context = context.applicationContext ?: context,
            onValidQr = { payload ->
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    latestView.performHapticFeedback(HapticFeedbackConstants.CONFIRM)
                } else {
                    latestView.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
                }
                latestOnQrScanned(payload)
            },
            onNonVeloxQr = {
                invalidHintCounter += 1
            },
            onFlashAvailabilityChanged = { available ->
                flashAvailable = available
                if (!available) flashEnabled = false
            },
            onFlashStateChanged = { enabled ->
                flashEnabled = enabled
            },
            onCameraError = { message ->
                cameraError = message
            },
        )
    }

    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
    ) { granted ->
        hasCameraPermission = granted
        if (granted) {
            permissionDeniedOnce = false
            cameraError = null
            textureViewHolder[0]?.let { tv ->
                if (tv.isAvailable) {
                    controller.start(tv)
                }
            }
        } else {
            permissionDeniedOnce = true
        }
    }

    LaunchedEffect(Unit) {
        if (!hasCameraPermission) {
            permissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    LaunchedEffect(invalidHintCounter) {
        if (invalidHintCounter > 0) {
            showInvalidHint = true
            delay(INVALID_HINT_DURATION_MS)
            showInvalidHint = false
        }
    }

    DisposableEffect(lifecycleOwner, controller) {
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_RESUME -> {
                    val granted = ContextCompat.checkSelfPermission(
                        context,
                        Manifest.permission.CAMERA,
                    ) == PackageManager.PERMISSION_GRANTED
                    if (granted != hasCameraPermission) {
                        hasCameraPermission = granted
                    }
                    if (granted && cameraError == null) {
                        textureViewHolder[0]?.let { tv ->
                            if (tv.isAvailable) {
                                controller.start(tv)
                            }
                        }
                    }
                }

                Lifecycle.Event.ON_STOP -> {
                    controller.stop()
                }

                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(observer)
            controller.release()
            textureViewHolder[0] = null
        }
    }

    val permanentlyDenied = remember(permissionDeniedOnce, hasCameraPermission) {
        if (hasCameraPermission || !permissionDeniedOnce) {
            false
        } else {
            val activity = context.findHostActivity()
            activity != null &&
                !ActivityCompat.shouldShowRequestPermissionRationale(
                    activity,
                    Manifest.permission.CAMERA,
                )
        }
    }

    Dialog(
        onDismissRequest = {
            controller.stop()
            latestOnDismiss()
        },
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            decorFitsSystemWindows = false,
        ),
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(VeloxColors.Obsidian),
        ) {
            if (hasCameraPermission && cameraError == null) {
                AndroidView(
                    factory = { viewCtx ->
                        TextureView(viewCtx).apply {
                            isOpaque = true
                            textureViewHolder[0] = this
                            surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                                override fun onSurfaceTextureAvailable(
                                    surfaceTexture: SurfaceTexture,
                                    width: Int,
                                    height: Int,
                                ) {
                                    controller.start(this@apply, width, height)
                                }

                                override fun onSurfaceTextureSizeChanged(
                                    surfaceTexture: SurfaceTexture,
                                    width: Int,
                                    height: Int,
                                ) {
                                    controller.updateTransform(this@apply, width, height)
                                }

                                override fun onSurfaceTextureDestroyed(
                                    surfaceTexture: SurfaceTexture,
                                ): Boolean {
                                    if (textureViewHolder[0] === this@apply) {
                                        textureViewHolder[0] = null
                                    }
                                    controller.stop()
                                    return true
                                }

                                override fun onSurfaceTextureUpdated(
                                    surfaceTexture: SurfaceTexture,
                                ) = Unit
                            }
                        }
                    },
                    modifier = Modifier.fillMaxSize(),
                )

                // Dark scrim with transparent square viewfinder and cyan corner brackets
                QrViewfinderOverlay(
                    modifier = Modifier.fillMaxSize(),
                )
            }

            // Top safe-area header (Title + optional Flash toggle + Close)
            Row(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .windowInsetsPadding(
                        WindowInsets.safeDrawing.only(
                            WindowInsetsSides.Top + WindowInsetsSides.Horizontal,
                        ),
                    )
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Surface(
                    shape = AetherPillShape,
                    color = VeloxColors.GlassBase.copy(alpha = 0.84f),
                    border = BorderStroke(1.dp, GlassCardBorderBrush),
                ) {
                    Text(
                        text = tr("Scansiona QR"),
                        style = MaterialTheme.typography.titleSmall,
                        color = VeloxColors.TextPrimary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .background(FluentGlassFillBrush)
                            .padding(horizontal = 16.dp, vertical = 11.dp),
                    )
                }

                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (hasCameraPermission && cameraError == null && flashAvailable) {
                        val torchDesc = if (flashEnabled) {
                            tr("Disattiva torcia")
                        } else {
                            tr("Attiva torcia")
                        }
                        val flashBg by animateColorAsState(
                            targetValue = if (flashEnabled) {
                                VeloxColors.CyanContainer.copy(alpha = 0.90f)
                            } else {
                                VeloxColors.GlassBase.copy(alpha = 0.84f)
                            },
                            animationSpec = tween(durationMillis = 160),
                            label = "qr_flash_bg",
                        )
                        val flashTextColor by animateColorAsState(
                            targetValue = if (flashEnabled) {
                                VeloxColors.CyanOnContainer
                            } else {
                                VeloxColors.TextPrimary
                            },
                            animationSpec = tween(durationMillis = 160),
                            label = "qr_flash_text",
                        )
                        Surface(
                            onClick = { controller.toggleTorch() },
                            modifier = Modifier
                                .heightIn(min = 48.dp)
                                .widthIn(min = 48.dp)
                                .semantics { contentDescription = torchDesc },
                            shape = AetherPillShape,
                            color = flashBg,
                            border = if (flashEnabled) {
                                BorderStroke(1.dp, AetherActivePillBorder)
                            } else {
                                BorderStroke(1.dp, GlassCardBorderBrush)
                            },
                        ) {
                            Box(
                                modifier = Modifier
                                    .background(if (flashEnabled) FluentGlassElevatedFillBrush else FluentGlassFillBrush)
                                    .padding(horizontal = 14.dp, vertical = 12.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text = if (flashEnabled) "Flash ON" else "Flash",
                                    style = MaterialTheme.typography.labelLarge,
                                    color = flashTextColor,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }

                    val closeScannerDesc = tr("Chiudi scanner QR")
                    Surface(
                        onClick = {
                            controller.stop()
                            latestOnDismiss()
                        },
                        modifier = Modifier
                            .heightIn(min = 48.dp)
                            .widthIn(min = 48.dp)
                            .semantics { contentDescription = closeScannerDesc },
                        shape = AetherPillShape,
                        color = VeloxColors.GlassBase.copy(alpha = 0.86f),
                        border = BorderStroke(1.dp, GlassCardBorderBrush),
                    ) {
                        Box(
                            modifier = Modifier
                                .background(FluentGlassFillBrush)
                                .padding(horizontal = 16.dp, vertical = 12.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                text = tr("Chiudi"),
                                style = MaterialTheme.typography.labelLarge,
                                color = VeloxColors.TextPrimary,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }

            // Bottom safe-area instruction / invalid QR hint
            if (hasCameraPermission && cameraError == null) {
                Column(
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .fillMaxWidth()
                        .windowInsetsPadding(
                            WindowInsets.safeDrawing.only(
                                WindowInsetsSides.Bottom + WindowInsetsSides.Horizontal,
                            ),
                        )
                        .padding(horizontal = 20.dp, vertical = 20.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    AnimatedVisibility(
                        visible = showInvalidHint,
                        enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                        exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                    ) {
                        Surface(
                            shape = RoundedCornerShape(22.dp),
                            color = VeloxColors.AmberContainer.copy(alpha = 0.94f),
                            border = BorderStroke(1.dp, VeloxColors.AmberBorder),
                        ) {
                            Text(
                                text = tr("Inquadra il QR Code mostrato in Velox sul PC"),
                                style = MaterialTheme.typography.labelLarge,
                                color = VeloxColors.Amber,
                                textAlign = TextAlign.Center,
                                modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp),
                            )
                        }
                    }

                    Surface(
                        shape = RoundedCornerShape(22.dp),
                        color = VeloxColors.GlassBase.copy(alpha = 0.86f),
                        border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
                    ) {
                        Text(
                            text = tr("Punta la fotocamera sul QR Code di Velox"),
                            style = MaterialTheme.typography.bodyMedium,
                            color = VeloxColors.TextPrimary,
                            textAlign = TextAlign.Center,
                            modifier = Modifier
                                .background(FluentGlassFillBrush)
                                .padding(horizontal = 18.dp, vertical = 11.dp),
                        )
                    }
                }
            }

            // Permission denied card
            AnimatedVisibility(
                visible = !hasCameraPermission,
                enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                modifier = Modifier
                    .align(Alignment.Center)
                    .windowInsetsPadding(WindowInsets.safeDrawing),
            ) {
                ScannerFallbackCard(
                    title = tr("Fotocamera necessaria"),
                    body = tr("Consenti la fotocamera per inquadrare il QR Code del PC, oppure cerca il PC per nome dalla Home."),
                    primaryLabel = if (permanentlyDenied) tr("Apri impostazioni") else tr("Riprova"),
                    onPrimaryClick = {
                        if (permanentlyDenied) {
                            val intent = Intent(
                                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                Uri.fromParts("package", context.packageName, null),
                            )
                            try {
                                context.startActivity(intent)
                            } catch (_: Exception) {
                                permissionLauncher.launch(Manifest.permission.CAMERA)
                            }
                        } else {
                            permissionLauncher.launch(Manifest.permission.CAMERA)
                        }
                    },
                    secondaryLabel = tr("Chiudi"),
                    onSecondaryClick = {
                        controller.stop()
                        latestOnDismiss()
                    },
                )
            }

            // Camera hardware / busy fallback card
            var lastCameraError by remember { mutableStateOf("") }
            val currentCameraError = cameraError
            if (currentCameraError != null) lastCameraError = currentCameraError
            AnimatedVisibility(
                visible = hasCameraPermission && currentCameraError != null,
                enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                modifier = Modifier
                    .align(Alignment.Center)
                    .windowInsetsPadding(WindowInsets.safeDrawing),
            ) {
                ScannerFallbackCard(
                    title = tr("Fotocamera non disponibile"),
                    body = currentCameraError ?: lastCameraError,
                    primaryLabel = tr("Riprova"),
                    onPrimaryClick = {
                        cameraError = null
                    },
                    secondaryLabel = tr("Chiudi"),
                    onSecondaryClick = {
                        controller.stop()
                        latestOnDismiss()
                    },
                )
            }
        }
    }
}

@Composable
private fun QrViewfinderOverlay(modifier: Modifier = Modifier) {
    BoxWithConstraints(modifier = modifier) {
        val boxSideDp = (minOf(maxWidth, maxHeight) * 0.62f).coerceIn(180.dp, 280.dp)
        Canvas(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen),
        ) {
            val sidePx = boxSideDp.toPx()
            val left = (size.width - sidePx) * 0.5f
            val top = (size.height - sidePx) * 0.5f
            val right = left + sidePx
            val bottom = top + sidePx
            val radiusPx = 20.dp.toPx()

            // Translucent dark backdrop
            drawRect(color = Color.Black.copy(alpha = 0.58f))

            // Transparent rounded cutout
            drawRoundRect(
                color = Color.Transparent,
                topLeft = Offset(left, top),
                size = ComposeSize(sidePx, sidePx),
                cornerRadius = CornerRadius(radiusPx, radiusPx),
                blendMode = BlendMode.Clear,
            )

            // Subtle inner frame border
            drawRoundRect(
                color = VeloxColors.Cyan.copy(alpha = 0.28f),
                topLeft = Offset(left, top),
                size = ComposeSize(sidePx, sidePx),
                cornerRadius = CornerRadius(radiusPx, radiusPx),
                style = Stroke(width = 1.dp.toPx()),
            )

            // Crisp rounded cyan corner brackets matching the cutout radius
            val arm = 30.dp.toPx()
            val stroke = Stroke(width = 3.5.dp.toPx(), cap = StrokeCap.Round)
            val accent = VeloxColors.Cyan

            val tl = Path().apply {
                moveTo(left, top + arm)
                lineTo(left, top + radiusPx)
                quadraticTo(left, top, left + radiusPx, top)
                lineTo(left + arm, top)
            }
            val tr = Path().apply {
                moveTo(right - arm, top)
                lineTo(right - radiusPx, top)
                quadraticTo(right, top, right, top + radiusPx)
                lineTo(right, top + arm)
            }
            val bl = Path().apply {
                moveTo(left, bottom - arm)
                lineTo(left, bottom - radiusPx)
                quadraticTo(left, bottom, left + radiusPx, bottom)
                lineTo(left + arm, bottom)
            }
            val br = Path().apply {
                moveTo(right - arm, bottom)
                lineTo(right - radiusPx, bottom)
                quadraticTo(right, bottom, right, bottom - radiusPx)
                lineTo(right, bottom - arm)
            }
            drawPath(tl, accent, style = stroke)
            drawPath(tr, accent, style = stroke)
            drawPath(bl, accent, style = stroke)
            drawPath(br, accent, style = stroke)
        }
    }
}

@Composable
private fun ScannerFallbackCard(
    title: String,
    body: String,
    primaryLabel: String,
    onPrimaryClick: () -> Unit,
    secondaryLabel: String,
    onSecondaryClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier
            .padding(24.dp)
            .fillMaxWidth()
            .widthIn(max = 400.dp),
        shape = AetherCardShape,
        color = VeloxColors.GlassBase.copy(alpha = 0.92f),
        border = BorderStroke(1.dp, GlassCardBorderBrush),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(FluentGlassElevatedFillBrush)
                .padding(22.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.Bold),
                color = VeloxColors.TextPrimary,
            )
            Text(
                text = body,
                style = MaterialTheme.typography.bodyMedium,
                color = VeloxColors.TextSecondary,
            )
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedButton(
                    onClick = onSecondaryClick,
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = 48.dp),
                    shape = AetherPillShape,
                    border = BorderStroke(1.dp, VeloxColors.GlassBorderTop),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
                    colors = ButtonDefaults.outlinedButtonColors(
                        containerColor = VeloxColors.GlassBase.copy(alpha = 0.72f),
                        contentColor = VeloxColors.TextPrimary,
                    ),
                ) {
                    Text(
                        text = secondaryLabel,
                        style = MaterialTheme.typography.labelLarge,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = 48.dp)
                        .clip(AetherPillShape)
                        .background(VeloxCtaGradient)
                        .border(1.dp, VeloxColors.GlassHighlight, AetherPillShape)
                        .clickable(role = Role.Button, onClick = onPrimaryClick)
                        .padding(horizontal = 12.dp, vertical = 12.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = primaryLabel,
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                        color = VeloxColors.CyanDeep,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

/**
 * Thread-safe, leak-free Camera2 + ImageReader + ZXing QR decoding engine.
 */
private class Camera2QrController(
    private val context: Context,
    private val onValidQr: (String) -> Unit,
    private val onNonVeloxQr: () -> Unit,
    private val onFlashAvailabilityChanged: (Boolean) -> Unit,
    private val onFlashStateChanged: (Boolean) -> Unit,
    private val onCameraError: (String) -> Unit,
) {
    private val lock = Any()
    private val imageLock = Any()
    private val decodeLock = Any()
    private val mainHandler = Handler(Looper.getMainLooper())
    private val scanned = AtomicBoolean(false)
    private val running = AtomicBoolean(false)
    private val sessionGeneration = AtomicLong(0L)
    private val qrReader = QRCodeReader()
    private val decodeHints: Map<DecodeHintType, Any> = mapOf(
        DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
        DecodeHintType.CHARACTER_SET to "UTF-8",
        DecodeHintType.TRY_HARDER to true,
        DecodeHintType.ALSO_INVERTED to true,
    )

    private var backgroundThread: HandlerThread? = null
    private var backgroundHandler: Handler? = null
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var previewRequestBuilder: CaptureRequest.Builder? = null
    private var imageReader: ImageReader? = null
    private var previewSurface: Surface? = null

    private var previewSize: Size = Size(1280, 720)
    private var sensorOrientation: Int = 90
    private var supportsContinuousAf: Boolean = false
    private var flashSupported: Boolean = false
    private var torchEnabled: Boolean = false
    private var isOpeningOrOpen: Boolean = false
    private var isReleased: Boolean = false

    private var lastDecodeMs: Long = 0L
    private var lastInvalidHintMs: Long = 0L

    fun start(
        textureView: TextureView,
        viewWidth: Int = textureView.width,
        viewHeight: Int = textureView.height,
    ) {
        if (scanned.get()) return
        val surfaceTexture = textureView.surfaceTexture ?: return
        val cameraManager = context.getSystemService(CameraManager::class.java)
        if (cameraManager == null) {
            postError { tr("Servizio fotocamera non disponibile su questo dispositivo.") }
            return
        }

        val cameraId: String
        val characteristics: CameraCharacteristics
        val chosenPreview: Size
        val chosenAnalysis: Size
        val chosenSensorOrientation: Int
        val chosenFlash: Boolean
        val chosenAf: Boolean
        try {
            val selected = selectCamera(cameraManager)
            if (selected == null) {
                postError { tr("Nessuna fotocamera trovata su questo dispositivo.") }
                return
            }
            cameraId = selected.first
            characteristics = selected.second
            val configMap = characteristics.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
            if (configMap == null) {
                postError { tr("Impossibile configurare il flusso video della fotocamera.") }
                return
            }
            val previewChoices = configMap.getOutputSizes(SurfaceTexture::class.java)?.filterNotNull().orEmpty()
            val yuvChoices = configMap.getOutputSizes(ImageFormat.YUV_420_888)?.filterNotNull().orEmpty()
            chosenPreview = pickBestSize(previewChoices, targetWidth = 1280, targetHeight = 720, maxPixels = 1920 * 1080)
            chosenAnalysis = pickBestSize(yuvChoices, targetWidth = 960, targetHeight = 720, maxPixels = 1280 * 960)
            chosenSensorOrientation = characteristics.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 90
            chosenFlash = characteristics.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
            val afModes = characteristics.get(CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES)
            chosenAf = afModes?.contains(CameraMetadata.CONTROL_AF_MODE_CONTINUOUS_PICTURE) == true
        } catch (_: CameraAccessException) {
            postError { tr("Impossibile accedere alla fotocamera. Chiudi altre app che la stanno usando e riprova.") }
            return
        } catch (_: RuntimeException) {
            postError { tr("Errore durante la lettura delle caratteristiche della fotocamera.") }
            return
        }

        val handler: Handler
        val activeGen: Long
        synchronized(lock) {
            if (isReleased || isOpeningOrOpen || scanned.get()) return
            activeGen = sessionGeneration.incrementAndGet()
            running.set(true)
            isOpeningOrOpen = true
            previewSize = chosenPreview
            sensorOrientation = chosenSensorOrientation
            flashSupported = chosenFlash
            supportsContinuousAf = chosenAf
            torchEnabled = false

            val thread = HandlerThread("VeloxQrCamera").apply { start() }
            backgroundThread = thread
            handler = Handler(thread.looper)
            backgroundHandler = handler

            val reader = ImageReader.newInstance(
                chosenAnalysis.width,
                chosenAnalysis.height,
                ImageFormat.YUV_420_888,
                2,
            )
            reader.setOnImageAvailableListener({ r -> onImageAvailable(r, activeGen) }, handler)
            imageReader = reader
        }

        mainHandler.post {
            onFlashAvailabilityChanged(chosenFlash)
            onFlashStateChanged(false)
            updateTransform(textureView, viewWidth, viewHeight)
        }

        surfaceTexture.setDefaultBufferSize(chosenPreview.width, chosenPreview.height)

        try {
            if (ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) !=
                PackageManager.PERMISSION_GRANTED
            ) {
                if (sessionGeneration.get() == activeGen) {
                    stop()
                }
                return
            }
            cameraManager.openCamera(
                cameraId,
                object : CameraDevice.StateCallback() {
                    override fun onOpened(camera: CameraDevice) {
                        val readerSurface: Surface?
                        val sessionSurface: Surface
                        val activeHandler: Handler?
                        synchronized(lock) {
                            if (isReleased || !isOpeningOrOpen || scanned.get() ||
                                sessionGeneration.get() != activeGen
                            ) {
                                try {
                                    camera.close()
                                } catch (_: Exception) {
                                }
                                return
                            }
                            cameraDevice = camera
                            readerSurface = imageReader?.surface
                            activeHandler = backgroundHandler
                            previewSurface?.release()
                            sessionSurface = Surface(surfaceTexture)
                            previewSurface = sessionSurface
                        }
                        if (readerSurface == null || activeHandler == null) {
                            if (sessionGeneration.get() == activeGen) {
                                stop()
                            }
                            return
                        }
                        createCaptureSession(camera, sessionSurface, readerSurface, activeHandler, activeGen)
                    }

                    override fun onDisconnected(camera: CameraDevice) {
                        try {
                            camera.close()
                        } catch (_: Exception) {
                        }
                        if (sessionGeneration.get() == activeGen) {
                            stop()
                        }
                    }

                    override fun onError(camera: CameraDevice, error: Int) {
                        try {
                            camera.close()
                        } catch (_: Exception) {
                        }
                        if (sessionGeneration.get() == activeGen) {
                            stop()
                            if (!scanned.get()) {
                                postError { tr("La fotocamera è occupata o non risponde. Riprova tra un istante.") }
                            }
                        }
                    }
                },
                handler,
            )
        } catch (_: SecurityException) {
            if (sessionGeneration.get() == activeGen) {
                stop()
                postError { tr("Permesso fotocamera non concesso.") }
            }
        } catch (_: CameraAccessException) {
            if (sessionGeneration.get() == activeGen) {
                stop()
                postError { tr("Impossibile aprire la fotocamera (occupata da un'altra app).") }
            }
        } catch (_: IllegalArgumentException) {
            if (sessionGeneration.get() == activeGen) {
                stop()
                postError { tr("Fotocamera selezionata non valida.") }
            }
        }
    }

    private fun createCaptureSession(
        camera: CameraDevice,
        previewTarget: Surface,
        analysisTarget: Surface,
        handler: Handler,
        activeGen: Long,
    ) {
        val stateCallback = object : CameraCaptureSession.StateCallback() {
            override fun onConfigured(session: CameraCaptureSession) {
                synchronized(lock) {
                    if (isReleased || !isOpeningOrOpen || cameraDevice !== camera ||
                        scanned.get() || sessionGeneration.get() != activeGen
                    ) {
                        try {
                            session.close()
                        } catch (_: Exception) {
                        }
                        return
                    }
                    captureSession = session
                    try {
                        val builder = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                            addTarget(previewTarget)
                            addTarget(analysisTarget)
                            if (supportsContinuousAf) {
                                set(
                                    CaptureRequest.CONTROL_AF_MODE,
                                    CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE,
                                )
                            }
                            set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)
                            set(
                                CaptureRequest.FLASH_MODE,
                                if (torchEnabled && flashSupported) {
                                    CaptureRequest.FLASH_MODE_TORCH
                                } else {
                                    CaptureRequest.FLASH_MODE_OFF
                                },
                            )
                        }
                        previewRequestBuilder = builder
                        session.setRepeatingRequest(builder.build(), null, handler)
                    } catch (_: CameraAccessException) {
                        postError { tr("Impossibile avviare l'anteprima della fotocamera.") }
                    } catch (_: IllegalStateException) {
                        // Session closed concurrently.
                    }
                }
            }

            override fun onConfigureFailed(session: CameraCaptureSession) {
                if (sessionGeneration.get() == activeGen) {
                    stop()
                    if (!scanned.get()) {
                        postError { tr("Configurazione della fotocamera non riuscita.") }
                    }
                }
            }
        }

        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                val outputs = listOf(
                    OutputConfiguration(previewTarget),
                    OutputConfiguration(analysisTarget),
                )
                val config = SessionConfiguration(
                    SessionConfiguration.SESSION_REGULAR,
                    outputs,
                    { command -> handler.post(command) },
                    stateCallback,
                )
                camera.createCaptureSession(config)
            } else {
                @Suppress("DEPRECATION")
                camera.createCaptureSession(
                    listOf(previewTarget, analysisTarget),
                    stateCallback,
                    handler,
                )
            }
        } catch (_: CameraAccessException) {
            if (sessionGeneration.get() == activeGen) {
                stop()
                postError { tr("Errore avvio sessione fotocamera.") }
            }
        } catch (_: IllegalStateException) {
            if (sessionGeneration.get() == activeGen) {
                stop()
            }
        }
    }

    fun toggleTorch() {
        synchronized(lock) {
            if (!flashSupported || isReleased || !isOpeningOrOpen) return
            val session = captureSession ?: return
            val builder = previewRequestBuilder ?: return
            val handler = backgroundHandler ?: return
            val next = !torchEnabled
            try {
                builder.set(
                    CaptureRequest.FLASH_MODE,
                    if (next) CaptureRequest.FLASH_MODE_TORCH else CaptureRequest.FLASH_MODE_OFF,
                )
                session.setRepeatingRequest(builder.build(), null, handler)
                torchEnabled = next
                mainHandler.post { onFlashStateChanged(next) }
            } catch (_: CameraAccessException) {
            } catch (_: IllegalStateException) {
            }
        }
    }

    fun updateTransform(textureView: TextureView, viewWidth: Int, viewHeight: Int) {
        if (viewWidth <= 0 || viewHeight <= 0) return
        val localPreviewSize: Size
        val localSensorOrientation: Int
        synchronized(lock) {
            localPreviewSize = previewSize
            localSensorOrientation = sensorOrientation
        }

        val rotation = getDisplayRotation(textureView.context)
        val viewRect = RectF(0f, 0f, viewWidth.toFloat(), viewHeight.toFloat())
        val centerX = viewRect.centerX()
        val centerY = viewRect.centerY()
        val swappedAtZero = localSensorOrientation == 90 || localSensorOrientation == 270
        val naturalW = if (swappedAtZero) localPreviewSize.height.toFloat() else localPreviewSize.width.toFloat()
        val naturalH = if (swappedAtZero) localPreviewSize.width.toFloat() else localPreviewSize.height.toFloat()
        if (naturalW <= 0f || naturalH <= 0f) return

        val bufferRect = RectF(0f, 0f, naturalW, naturalH)
        bufferRect.offset(centerX - bufferRect.centerX(), centerY - bufferRect.centerY())

        val matrix = Matrix()
        matrix.setRectToRect(viewRect, bufferRect, Matrix.ScaleToFit.FILL)
        if (rotation == Surface.ROTATION_90 || rotation == Surface.ROTATION_270) {
            val scale = maxOf(viewWidth.toFloat() / naturalH, viewHeight.toFloat() / naturalW)
            matrix.postScale(scale, scale, centerX, centerY)
            matrix.postRotate((90 * (rotation - 2)).toFloat(), centerX, centerY)
        } else {
            val scale = maxOf(viewWidth.toFloat() / naturalW, viewHeight.toFloat() / naturalH)
            matrix.postScale(scale, scale, centerX, centerY)
            if (rotation == Surface.ROTATION_180) {
                matrix.postRotate(180f, centerX, centerY)
            }
        }
        textureView.setTransform(matrix)
    }

    private fun onImageAvailable(reader: ImageReader, activeGen: Long) {
        if (sessionGeneration.get() != activeGen || !running.get() || scanned.get()) return

        val frameBytes: ByteArray
        val width: Int
        val height: Int

        synchronized(imageLock) {
            val isCurrentReader = synchronized(lock) {
                imageReader === reader &&
                    !isReleased &&
                    running.get() &&
                    sessionGeneration.get() == activeGen
            }
            if (!isCurrentReader || scanned.get()) return
            val image: Image = try {
                reader.acquireLatestImage()
            } catch (_: IllegalStateException) {
                null
            } ?: return

            try {
                val now = SystemClock.elapsedRealtime()
                if (now - lastDecodeMs < DECODE_MIN_INTERVAL_MS) return
                lastDecodeMs = now

                width = image.width
                height = image.height
                if (width <= 0 || height <= 0) return

                // Copy into an isolated local ByteArray under imageLock so concurrent teardown
                // or rapid stop()/start() cycles can never corrupt the luma buffer mid-decode.
                frameBytes = extractLumaPlane(image, width, height)
            } finally {
                try {
                    image.close()
                } catch (_: Exception) {
                }
            }
        }

        if (sessionGeneration.get() != activeGen || !running.get() || scanned.get()) return

        // Serialize ZXing QRCodeReader access across potentially overlapping HandlerThreads.
        var shouldNotifyInvalid = false
        val validPayload = synchronized(decodeLock) {
            if (sessionGeneration.get() != activeGen || !running.get() || scanned.get()) {
                return
            }
            val decoded = decodeQrFromLuma(frameBytes, width, height) ?: return
            val trimmed = decoded.trim()
            if (trimmed.lowercase(Locale.US).startsWith("velox://") && trimmed.length > 8) {
                trimmed
            } else {
                val now = SystemClock.elapsedRealtime()
                if (now - lastInvalidHintMs >= 1000L) {
                    lastInvalidHintMs = now
                    shouldNotifyInvalid = true
                }
                null
            }
        }

        if (validPayload != null) {
            if (sessionGeneration.get() == activeGen && running.get() && !scanned.get()) {
                mainHandler.post {
                    val active = synchronized(lock) {
                        !isReleased && sessionGeneration.get() == activeGen && running.get()
                    }
                    if (active && scanned.compareAndSet(false, true)) {
                        stop()
                        onValidQr(validPayload)
                    }
                }
            }
        } else if (shouldNotifyInvalid && sessionGeneration.get() == activeGen && running.get()) {
            mainHandler.post {
                if (sessionGeneration.get() == activeGen && running.get()) {
                    onNonVeloxQr()
                }
            }
        }
    }

    private fun extractLumaPlane(image: Image, width: Int, height: Int): ByteArray {
        val plane = image.planes[0]
        val buffer = plane.buffer
        val rowStride = plane.rowStride
        val pixelStride = plane.pixelStride
        val needed = width * height
        val out = ByteArray(needed)
        val limit = buffer.limit()
        if (pixelStride == 1 && rowStride == width && limit >= needed) {
            buffer.position(0)
            buffer.get(out, 0, needed)
        } else if (pixelStride == 1) {
            for (row in 0 until height) {
                val rowStart = row * rowStride
                if (rowStart >= limit) break
                val copyLen = minOf(width, limit - rowStart)
                buffer.position(rowStart)
                buffer.get(out, row * width, copyLen)
            }
        } else {
            for (row in 0 until height) {
                val rowStart = row * rowStride
                for (col in 0 until width) {
                    val idx = rowStart + col * pixelStride
                    if (idx >= limit) break
                    out[row * width + col] = buffer.get(idx)
                }
            }
        }
        return out
    }

    private fun decodeQrFromLuma(yBytes: ByteArray, width: Int, height: Int): String? {
        // 1. Fast center square crop matching viewfinder
        val cropSide = (minOf(width, height) * 0.78f).toInt().coerceIn(64, minOf(width, height))
        val cropLeft = ((width - cropSide) / 2).coerceAtLeast(0)
        val cropTop = ((height - cropSide) / 2).coerceAtLeast(0)
        val centerSource = PlanarYUVLuminanceSource(
            yBytes,
            width,
            height,
            cropLeft,
            cropTop,
            cropSide,
            cropSide,
            false,
        )
        tryDecodeSource(centerSource)?.let { return it }

        // 2. Full-frame fallback (handles closer/larger QR codes or off-center framing)
        val fullSource = PlanarYUVLuminanceSource(
            yBytes,
            width,
            height,
            0,
            0,
            width,
            height,
            false,
        )
        return tryDecodeSource(fullSource)
    }

    private fun tryDecodeSource(source: PlanarYUVLuminanceSource): String? {
        try {
            return qrReader.decode(BinaryBitmap(HybridBinarizer(source)), decodeHints).text
        } catch (_: ReaderException) {
            // Try global histogram binarizer for high-glare monitors
        } finally {
            qrReader.reset()
        }
        try {
            return qrReader.decode(BinaryBitmap(GlobalHistogramBinarizer(source)), decodeHints).text
        } catch (_: ReaderException) {
            return null
        } finally {
            qrReader.reset()
        }
    }

    fun stop() {
        val sessionToClose: CameraCaptureSession?
        val cameraToClose: CameraDevice?
        val readerToClose: ImageReader?
        val surfaceToRelease: Surface?
        val threadToQuit: HandlerThread?

        synchronized(lock) {
            running.set(false)
            sessionGeneration.incrementAndGet()
            isOpeningOrOpen = false
            torchEnabled = false
            previewRequestBuilder = null
            sessionToClose = captureSession
            captureSession = null
            cameraToClose = cameraDevice
            cameraDevice = null
            readerToClose = imageReader
            imageReader = null
            surfaceToRelease = previewSurface
            previewSurface = null
            threadToQuit = backgroundThread
            backgroundThread = null
            backgroundHandler = null
        }

        try {
            sessionToClose?.close()
        } catch (_: Exception) {
        }
        try {
            cameraToClose?.close()
        } catch (_: Exception) {
        }
        synchronized(imageLock) {
            try {
                readerToClose?.setOnImageAvailableListener(null, null)
                readerToClose?.close()
            } catch (_: Exception) {
            }
        }
        try {
            surfaceToRelease?.release()
        } catch (_: Exception) {
        }
        if (threadToQuit != null) {
            threadToQuit.quitSafely()
        }
        mainHandler.post { onFlashStateChanged(false) }
    }

    fun release() {
        synchronized(lock) {
            isReleased = true
        }
        stop()
        mainHandler.removeCallbacksAndMessages(null)
    }

    private fun postError(messageProvider: () -> String) {
        mainHandler.post { onCameraError(messageProvider()) }
    }

    private fun selectCamera(manager: CameraManager): Pair<String, CameraCharacteristics>? {
        val ids = manager.cameraIdList
        if (ids.isEmpty()) return null
        var fallback: Pair<String, CameraCharacteristics>? = null
        for (id in ids) {
            val chars = manager.getCameraCharacteristics(id)
            val facing = chars.get(CameraCharacteristics.LENS_FACING)
            if (facing == CameraCharacteristics.LENS_FACING_BACK) {
                return id to chars
            }
            if (fallback == null) {
                fallback = id to chars
            }
        }
        return fallback
    }

    private fun pickBestSize(
        choices: List<Size>,
        targetWidth: Int,
        targetHeight: Int,
        maxPixels: Int,
    ): Size {
        if (choices.isEmpty()) return Size(targetWidth, targetHeight)
        val withinCap = choices.filter { it.width * it.height <= maxPixels }
        val pool = withinCap.ifEmpty { choices }
        val targetPixels = targetWidth * targetHeight
        return pool.minByOrNull { size ->
            val areaDiff = abs(size.width * size.height - targetPixels)
            val aspectPenalty = if (size.width >= size.height) 0 else 500_000
            areaDiff + aspectPenalty
        } ?: Size(targetWidth, targetHeight)
    }
}

private fun getDisplayRotation(context: Context): Int {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        try {
            context.display?.rotation?.let { return it }
        } catch (_: UnsupportedOperationException) {
            // Fall through to WindowManager lookup if context has no associated display.
        }
    }
    val wm = context.getSystemService(Context.WINDOW_SERVICE) as? WindowManager
    @Suppress("DEPRECATION")
    return wm?.defaultDisplay?.rotation ?: Surface.ROTATION_0
}

private fun Context.findHostActivity(): Activity? {
    var current: Context? = this
    while (current is ContextWrapper) {
        if (current is Activity) return current
        current = current.baseContext
    }
    return current as? Activity
}
