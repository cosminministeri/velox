package com.velox.remote.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

/**
 * Obsidian Glass Studio design tokens for Velox v0.22.0+.
 */
object VeloxColors {
    // Obsidian Glass Studio canvas & layered surfaces
    val Obsidian = Color(0xFF060A13)
    val GlassCard = Color(0xFF0D1526)
    val SlateSurface = GlassCard
    val SlateContainer = Color(0xFF101A2F)
    val ElevatedSurface = Color(0xFF131F36)
    val SlateElevated = ElevatedSurface

    // Borders & luminous top-rim highlights
    val SlateBorder = Color(0xFF1E2E4A)
    val SlateBorderSubtle = Color(0xFF17243B)
    val LuminousTopRim = Color(0xFF2A4066)
    val GlassHighlight = Color(0x1FFFFFFF)

    // Electric Cyan & Hyper Blue flagship accents
    val Cyan = Color(0xFF00D4FF)
    val HyperBlue = Color(0xFF2563EB)
    val Sky = Color(0xFF0EA5E9)
    val CyanDeep = Color(0xFF03121C)
    val CyanContainer = Color(0xFF0A2438)
    val CyanBorder = Color(0xFF165275)
    val CyanOnContainer = Color(0xFFB8F2FF)
    val CyanGlow = Color(0x2E00D4FF)

    // Violet Mobile & Indigo accents
    val Violet = Color(0xFF8B5CF6)
    val VioletContainer = Color(0xFF1B153A)
    val VioletBorder = Color(0xFF3E307D)
    val VioletOnContainer = Color(0xFFDDD6FE)

    val Indigo = Color(0xFF818CF8)
    val IndigoContainer = Color(0xFF161C3B)
    val IndigoBorder = Color(0xFF313B75)

    // Typography hierarchy (WCAG AA+ on Obsidian & GlassCard)
    val TextPrimary = Color(0xFFF3F7FC)
    val TextSecondary = Color(0xFF94A6C2)
    val TextMuted = Color(0xFF8FA3BC)

    // Semantic status colors
    val Emerald = Color(0xFF10B981)
    val EmeraldGlow = Color(0x4D10B981)
    val EmeraldContainer = Color(0xFF08261E)
    val EmeraldBorder = Color(0xFF135443)
    val EmeraldOnContainer = Color(0xFFD1FAE5)

    val Amber = Color(0xFFF59E0B)
    val AmberContainer = Color(0xFF291D07)
    val AmberBorder = Color(0xFF5C400B)

    val Rose = Color(0xFFF43F5E)
    val RoseContainer = Color(0xFF2D1019)
    val RoseBorder = Color(0xFF631E31)
    val RoseOnContainer = Color(0xFFFFD1DA)
}

/** Deep vertical obsidian canvas gradient for root surfaces. */
val ObsidianCanvasBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        Color(0xFF060A13),
        Color(0xFF080E1B),
        Color(0xFF060A13),
    ),
)

/** Flagship Electric Cyan -> Hyper Blue gradient for primary thumb CTAs. */
val VeloxCtaGradient: Brush = Brush.horizontalGradient(
    colors = listOf(
        VeloxColors.Cyan,
        VeloxColors.HyperBlue,
    ),
)

/** Disabled state gradient matching CTA geometry without visual jump. */
val VeloxCtaDisabledGradient: Brush = Brush.horizontalGradient(
    colors = listOf(
        VeloxColors.Cyan.copy(alpha = 0.42f),
        VeloxColors.HyperBlue.copy(alpha = 0.42f),
    ),
)

/** Subtle luminous top-rim glass card border brush. */
val GlassCardBorderBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        VeloxColors.LuminousTopRim,
        VeloxColors.SlateBorder,
        VeloxColors.SlateBorderSubtle,
    ),
)

/** Active / online glass card border with soft cyan top-rim sheen. */
val GlassCardBorderActiveBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        VeloxColors.Cyan.copy(alpha = 0.56f),
        VeloxColors.CyanBorder,
        VeloxColors.SlateBorder,
    ),
)

/** Luminous glass medallion gradient for Desktop / PC devices. */
val DesktopIconGradient: Brush = Brush.linearGradient(
    colors = listOf(
        VeloxColors.Cyan.copy(alpha = 0.24f),
        VeloxColors.HyperBlue.copy(alpha = 0.22f),
    ),
)

/** Luminous glass medallion gradient for Mobile / Android devices. */
val MobileIconGradient: Brush = Brush.linearGradient(
    colors = listOf(
        VeloxColors.Violet.copy(alpha = 0.28f),
        VeloxColors.HyperBlue.copy(alpha = 0.18f),
    ),
)

private val VeloxDarkColorScheme = darkColorScheme(
    primary = VeloxColors.Cyan,
    onPrimary = VeloxColors.CyanDeep,
    primaryContainer = VeloxColors.CyanContainer,
    onPrimaryContainer = VeloxColors.CyanOnContainer,
    secondary = VeloxColors.TextSecondary,
    onSecondary = VeloxColors.Obsidian,
    secondaryContainer = VeloxColors.ElevatedSurface,
    onSecondaryContainer = VeloxColors.TextPrimary,
    tertiary = VeloxColors.Emerald,
    onTertiary = VeloxColors.Obsidian,
    tertiaryContainer = VeloxColors.EmeraldContainer,
    onTertiaryContainer = VeloxColors.EmeraldOnContainer,
    background = VeloxColors.Obsidian,
    onBackground = VeloxColors.TextPrimary,
    surface = VeloxColors.GlassCard,
    onSurface = VeloxColors.TextPrimary,
    surfaceVariant = VeloxColors.ElevatedSurface,
    onSurfaceVariant = VeloxColors.TextSecondary,
    surfaceContainerLow = VeloxColors.GlassCard,
    surfaceContainer = VeloxColors.SlateContainer,
    surfaceContainerHigh = VeloxColors.ElevatedSurface,
    outline = VeloxColors.SlateBorder,
    outlineVariant = VeloxColors.SlateBorderSubtle,
    error = VeloxColors.Rose,
    onError = Color(0xFF2A090D),
    errorContainer = VeloxColors.RoseContainer,
    onErrorContainer = VeloxColors.RoseOnContainer,
)

private val VeloxTypography = Typography(
    headlineMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Bold,
        fontSize = 28.sp,
        lineHeight = 34.sp,
        letterSpacing = (-0.5).sp,
    ),
    titleMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 16.sp,
        lineHeight = 22.sp,
        letterSpacing = 0.sp,
    ),
    titleSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 14.sp,
        lineHeight = 20.sp,
        letterSpacing = 0.1.sp,
    ),
    bodyMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 14.sp,
        lineHeight = 20.sp,
    ),
    bodySmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 12.sp,
        lineHeight = 17.sp,
    ),
    labelLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 14.sp,
        lineHeight = 20.sp,
        letterSpacing = 0.1.sp,
    ),
    labelMedium = TextStyle(
        fontFamily = FontFamily.Monospace,
        fontWeight = FontWeight.Medium,
        fontSize = 12.sp,
        lineHeight = 16.sp,
        letterSpacing = 0.2.sp,
    ),
    labelSmall = TextStyle(
        fontFamily = FontFamily.Monospace,
        fontWeight = FontWeight.Medium,
        fontSize = 11.sp,
        lineHeight = 14.sp,
        letterSpacing = 0.4.sp,
    ),
)

@Composable
fun VeloxTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = VeloxDarkColorScheme,
        typography = VeloxTypography,
        content = content,
    )
}
