package com.velox.remote.ui.theme

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/**
 * Aether Glass design tokens for Velox (100% aligned with Windows flagship `ui_d2d.rs`).
 *
 * Preserves all legacy [VeloxColors] symbol names for zero-regression compatibility while upgrading
 * the visual system to `#151518` obsidian canvas + `#0A84FF` / `#5E5CE6` dual radial blooms,
 * `#EBF2FF` frosted glass cards (`20.dp` radius), and `#6EB5FF` Aether Sky pill CTAs with
 * `#101114` high-contrast dark ink.
 */
object VeloxColors {
    // Deep Aether Glass canvas & layered surfaces
    val Obsidian = Color(0xFF151518)
    val GlassBase = Color(0xFF1C1C22)
    val GlassSheen = Color(0xFFEBF2FF).copy(alpha = 0.062f)
    val GlassElevatedSheen = Color(0xFFEBF2FF).copy(alpha = 0.095f)
    val GlassCardTranslucent = Color(0xD91C1C22)

    // Opaque-safe Aether Glass surfaces (composited #1C1C22 + 6.2% / 9.5% #EBF2FF sheen)
    val GlassCard = Color(0xFF21222A)
    val SlateSurface = GlassCard
    val SlateContainer = Color(0xFF1A1B20)
    val ElevatedSurface = Color(0xFF23242B)
    val SlateElevated = ElevatedSurface
    val InputSurface = Color(0xFF232327)

    // Subtle 1dp borders & top specular rim (White 14% -> 6% -> 3%)
    val GlassBorderTop = Color.White.copy(alpha = 0.14f)
    val GlassBorderMid = Color.White.copy(alpha = 0.06f)
    val GlassBorderBottom = Color.White.copy(alpha = 0.03f)
    val SlateBorder = Color(0xFF2F313B)
    val SlateBorderSubtle = Color(0xFF25262E)
    val LuminousTopRim = Color.White.copy(alpha = 0.14f)
    val GlassHighlight = Color.White.copy(alpha = 0.24f)

    // Aether Sky (#6EB5FF) & Vivid Blue (#0A84FF) flagship accents
    val Cyan = Color(0xFF6EB5FF)
    val HyperBlue = Color(0xFF0A84FF)
    val Sky = Color(0xFF5CA6FA)
    val CyanDeep = Color(0xFF101114)
    val CyanContainer = Color(0xFF223044)
    val CyanBorder = Color(0xFF6EB5FF).copy(alpha = 0.45f)
    val CyanOnContainer = Color(0xFFEAF3FF)
    val CyanGlow = Color(0xFF0A84FF).copy(alpha = 0.14f)

    // Violet Mobile & Indigo Aether accents
    val Violet = Color(0xFFBF5AF2)
    val VioletContainer = Color(0xFF2D1E38)
    val VioletBorder = Color(0xFFBF5AF2).copy(alpha = 0.42f)
    val VioletOnContainer = Color(0xFFF3E2FF)

    val Indigo = Color(0xFF5E5CE6)
    val IndigoContainer = Color(0xFF20203A)
    val IndigoBorder = Color(0xFF5E5CE6).copy(alpha = 0.42f)

    // Typography hierarchy (WCAG AA+ on #151518 & Aether Glass surfaces)
    val TextPrimary = Color(0xFFF5F5F7)
    val TextSecondary = Color(0xFFA1A1A6)
    val TextMuted = Color(0xFF8E8E93)

    // Apple / Aether semantic status colors
    val Emerald = Color(0xFF32D74B)
    val EmeraldGlow = Color(0xFF32D74B).copy(alpha = 0.34f)
    val EmeraldContainer = Color(0xFF172C1E)
    val EmeraldBorder = Color(0xFF32D74B).copy(alpha = 0.38f)
    val EmeraldOnContainer = Color(0xFFD5FCE0)

    val Amber = Color(0xFFFF9F0A)
    val AmberContainer = Color(0xFF322514)
    val AmberBorder = Color(0xFFFF9F0A).copy(alpha = 0.40f)

    val Rose = Color(0xFFFF453A)
    val RoseContainer = Color(0xFF341B1C)
    val RoseBorder = Color(0xFFFF453A).copy(alpha = 0.44f)
    val RoseOnContainer = Color(0xFFFFD8D5)
}

/** Consistent Aether Glass card geometry (`20.dp` matching Windows `ui_d2d.rs`). */
val AetherCardShape: RoundedCornerShape = RoundedCornerShape(20.dp)

/** Consistent Aether Glass pill geometry (`999.dp` for search bar, CTAs, chips & segmented tabs). */
val AetherPillShape: RoundedCornerShape = RoundedCornerShape(999.dp)

/** Glass-blue active pill fill (`#6EB5FF` @ 22%) for selected tabs, segments & secondary pills. */
val AetherActivePillFill: Color = Color(0xFF6EB5FF).copy(alpha = 0.22f)

/** Glass-blue active pill border (`#6EB5FF` @ 48%) paired with [AetherActivePillFill]. */
val AetherActivePillBorder: Color = Color(0xFF6EB5FF).copy(alpha = 0.48f)

/**
 * Continuous Aether Glass ambient backdrop: `#151518` base with soft top-left `#0A84FF` (`14% -> 0%`)
 * and bottom-right `#5E5CE6` (`11% -> 0%`) radial blooms.
 *
 * Uses [drawWithCache] so radial brushes are allocated only when layout dimensions change (zero
 * per-frame allocations, 0% idle overhead).
 */
fun Modifier.aetherGlassBackdrop(): Modifier = this
    .background(VeloxColors.Obsidian)
    .drawWithCache {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) {
            return@drawWithCache onDrawBehind { }
        }
        val maxDim = maxOf(w, h)
        val topLeftGlow = Brush.radialGradient(
            colors = listOf(
                VeloxColors.HyperBlue.copy(alpha = 0.14f),
                VeloxColors.HyperBlue.copy(alpha = 0.04f),
                Color.Transparent,
            ),
            center = Offset(x = w * 0.12f, y = h * 0.06f),
            radius = (maxDim * 0.68f).coerceAtLeast(1f),
        )
        val bottomRightGlow = Brush.radialGradient(
            colors = listOf(
                VeloxColors.Indigo.copy(alpha = 0.11f),
                VeloxColors.Indigo.copy(alpha = 0.03f),
                Color.Transparent,
            ),
            center = Offset(x = w * 0.90f, y = h * 0.88f),
            radius = (maxDim * 0.66f).coerceAtLeast(1f),
        )
        onDrawBehind {
            drawRect(brush = topLeftGlow)
            drawRect(brush = bottomRightGlow)
        }
    }

/** Full-size container wrapping [content] over the continuous Aether Glass dual-radial backdrop. */
@Composable
fun AetherGlassBackground(
    modifier: Modifier = Modifier,
    content: @Composable BoxScope.() -> Unit,
) {
    Box(
        modifier = modifier
            .fillMaxSize()
            .aetherGlassBackdrop(),
        content = content,
    )
}

/** Deep vertical Aether Glass canvas gradient for root surfaces (`#151518`). */
val ObsidianCanvasBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        Color(0xFF151518),
        Color(0xFF17171C),
        Color(0xFF151518),
    ),
)

/** Translucent Aether Glass card fill (`#EBF2FF` ~6.2% resting top-lit overlay). */
val FluentGlassFillBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        Color(0xFFEBF2FF).copy(alpha = 0.072f),
        Color(0xFFEBF2FF).copy(alpha = 0.062f),
        Color(0xFFEBF2FF).copy(alpha = 0.044f),
    ),
)

/** Elevated Aether Glass surface fill (`#EBF2FF` ~9.5% top-lit overlay for hover/modals/active). */
val FluentGlassElevatedFillBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        Color(0xFFEBF2FF).copy(alpha = 0.112f),
        Color(0xFFEBF2FF).copy(alpha = 0.095f),
        Color(0xFFEBF2FF).copy(alpha = 0.072f),
    ),
)

/** Soft Aether Sky (`#6EB5FF -> #5CA6FA`) gradient for primary pill CTAs with `#101114` ink. */
val VeloxCtaGradient: Brush = Brush.verticalGradient(
    colors = listOf(
        VeloxColors.Cyan,
        VeloxColors.Sky,
    ),
)

/** Disabled state gradient matching CTA geometry without visual jump. */
val VeloxCtaDisabledGradient: Brush = Brush.verticalGradient(
    colors = listOf(
        VeloxColors.Cyan.copy(alpha = 0.38f),
        VeloxColors.Sky.copy(alpha = 0.38f),
    ),
)

/** Subtle 1dp Aether Glass border with top specular rim (`White 14% -> 6% -> 3%`). */
val GlassCardBorderBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        VeloxColors.GlassBorderTop,
        VeloxColors.GlassBorderMid,
        VeloxColors.GlassBorderBottom,
    ),
)

/** Active / online Aether Glass border with soft Aether Sky specular rim (`#6EB5FF` @ 45%). */
val GlassCardBorderActiveBrush: Brush = Brush.verticalGradient(
    colors = listOf(
        VeloxColors.Cyan.copy(alpha = 0.45f),
        Color.White.copy(alpha = 0.12f),
        VeloxColors.Cyan.copy(alpha = 0.14f),
    ),
)

/** Luminous glass medallion gradient for Desktop / PC devices (`#0A84FF -> #5E5CE6`). */
val DesktopIconGradient: Brush = Brush.linearGradient(
    colors = listOf(
        VeloxColors.HyperBlue.copy(alpha = 0.24f),
        VeloxColors.Indigo.copy(alpha = 0.22f),
    ),
)

/** Luminous glass medallion gradient for Mobile / Android devices (`#BF5AF2 -> #5E5CE6`). */
val MobileIconGradient: Brush = Brush.linearGradient(
    colors = listOf(
        VeloxColors.Violet.copy(alpha = 0.24f),
        VeloxColors.Indigo.copy(alpha = 0.22f),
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
    onTertiary = VeloxColors.CyanDeep,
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
    onError = VeloxColors.CyanDeep,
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
