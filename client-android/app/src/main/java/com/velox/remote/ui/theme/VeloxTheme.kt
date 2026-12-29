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
 * Fluent Glass design tokens for Velox (coherent with Windows 11 Fluent Glass).
 */
object VeloxColors {
    // Deep atmospheric canvas & Fluent Glass layered surfaces
    val Obsidian = Color(0xFF070B14)
    val GlassBase = Color(0xFF0E1626)
    val GlassSheen = Color.White.copy(alpha = 0.065f)
    val GlassElevatedSheen = Color.White.copy(alpha = 0.095f)
    val GlassCardTranslucent = Color(0xCC0E1626)

    // Opaque-safe Fluent Glass surfaces (composited #0E1626 + 6.5% / 9.5% white sheen)
    val GlassCard = Color(0xFF1A2232)
    val SlateSurface = GlassCard
    val SlateContainer = Color(0xFF131C2E)
    val ElevatedSurface = Color(0xFF212B3D)
    val SlateElevated = ElevatedSurface

    // Subtle 1dp borders & luminous top-highlight rim (White 18% -> 6%)
    val GlassBorderTop = Color.White.copy(alpha = 0.18f)
    val GlassBorderMid = Color.White.copy(alpha = 0.10f)
    val GlassBorderBottom = Color.White.copy(alpha = 0.06f)
    val SlateBorder = Color(0xFF25344E)
    val SlateBorderSubtle = Color(0xFF1A273E)
    val LuminousTopRim = Color(0xFF354A6D)
    val GlassHighlight = Color.White.copy(alpha = 0.18f)

    // Electric Cyan & Hyper Blue flagship accents
    val Cyan = Color(0xFF00D4FF)
    val HyperBlue = Color(0xFF2563EB)
    val Sky = Color(0xFF0EA5E9)
    val CyanDeep = Color(0xFF03121C)
    val CyanContainer = Color(0xFF0B253A)
    val CyanBorder = Color(0xFF1B5B82)
    val CyanOnContainer = Color(0xFFC2F4FF)
    val CyanGlow = Color(0x2E00D4FF)

    // Violet Mobile & Indigo accents
    val Violet = Color(0xFF8B5CF6)
    val VioletContainer = Color(0xFF1E173E)
    val VioletBorder = Color(0xFF47378C)
    val VioletOnContainer = Color(0xFFE3DCFE)

    val Indigo = Color(0xFF818CF8)
    val IndigoContainer = Color(0xFF181F40)
    val IndigoBorder = Color(0xFF364282)

    // Typography hierarchy (WCAG AA+ on #070B14 & Fluent Glass surfaces)
    val TextPrimary = Color(0xFFF5F8FD)
    val TextSecondary = Color(0xFFA2B3CD)
    val TextMuted = Color(0xFF8EA1BD)

    // Semantic status colors
    val Emerald = Color(0xFF10B981)
    val EmeraldGlow = Color(0x5210B981)
    val EmeraldContainer = Color(0xFF092A21)
    val EmeraldBorder = Color(0xFF17614E)
    val EmeraldOnContainer = Color(0xFFD6FBEB)

    val Amber = Color(0xFFF59E0B)
    val AmberContainer = Color(0xFF2D2009)
    val AmberBorder = Color(0xFF69490F)

    val Rose = Color(0xFFF43F5E)
    val RoseContainer = Color(0xFF31121D)
    val RoseBorder = Color(0xFF6E2238)
    val RoseOnContainer = Color(0xFFFFD6DF)
}

/** Deep vertical Fluent Glass canvas gradient for root surfaces (#070B14). */
val ObsidianCanvasBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        Color(0xFF070B14),
        Color(0xFF0A1120),
        Color(0xFF070B14),
    ),
)

/** Translucent Fluent Glass surface sheen (~6.5% white top-lit overlay on #0E1626). */
val FluentGlassFillBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        Color.White.copy(alpha = 0.080f),
        Color.White.copy(alpha = 0.065f),
        Color.White.copy(alpha = 0.045f),
    ),
)

/** Elevated Fluent Glass surface sheen (~9.5% white top-lit overlay on #0E1626). */
val FluentGlassElevatedFillBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        Color.White.copy(alpha = 0.115f),
        Color.White.copy(alpha = 0.095f),
        Color.White.copy(alpha = 0.070f),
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

/** Subtle 1dp Fluent Glass border with luminous top highlight (White 18% -> 6%). */
val GlassCardBorderBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        VeloxColors.GlassBorderTop,
        VeloxColors.GlassBorderMid,
        VeloxColors.GlassBorderBottom,
    ),
)

/** Active / online Fluent Glass border with soft cyan-white top-rim sheen. */
val GlassCardBorderActiveBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        VeloxColors.Cyan.copy(alpha = 0.52f),
        Color.White.copy(alpha = 0.16f),
        VeloxColors.Cyan.copy(alpha = 0.16f),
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
        lineHeight = 21.sp,
    ),
    bodySmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 12.sp,
        lineHeight = 18.sp,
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
