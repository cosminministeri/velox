package com.velox.remote.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

object VeloxColors {
    val Obsidian = Color(0xFF0B0F17)
    val SlateSurface = Color(0xFF111827)
    val SlateContainer = Color(0xFF151E2E)
    val SlateElevated = Color(0xFF1B263B)
    val SlateBorder = Color(0xFF26334A)
    val SlateBorderSubtle = Color(0xFF1C273B)

    val Cyan = Color(0xFF22D3EE)
    val CyanDeep = Color(0xFF041A21)
    val CyanContainer = Color(0xFF0B2C38)
    val CyanBorder = Color(0xFF164E63)
    val CyanOnContainer = Color(0xFFA5F3FC)

    val TextPrimary = Color(0xFFF1F5F9)
    val TextSecondary = Color(0xFF94A3B8)
    val TextMuted = Color(0xFF8FA3BC)

    val Emerald = Color(0xFF34D399)
    val EmeraldContainer = Color(0xFF0A2922)
    val EmeraldBorder = Color(0xFF145343)
    val EmeraldOnContainer = Color(0xFFD1FAE5)

    val Amber = Color(0xFFFBBF24)
    val AmberContainer = Color(0xFF2B2009)
    val AmberBorder = Color(0xFF5A3E0C)

    val Rose = Color(0xFFF87171)
    val RoseContainer = Color(0xFF2E1217)
    val RoseBorder = Color(0xFF5E1F27)
    val RoseOnContainer = Color(0xFFFECACA)
}

private val VeloxDarkColorScheme = darkColorScheme(
    primary = VeloxColors.Cyan,
    onPrimary = VeloxColors.CyanDeep,
    primaryContainer = VeloxColors.CyanContainer,
    onPrimaryContainer = VeloxColors.CyanOnContainer,
    secondary = VeloxColors.TextSecondary,
    onSecondary = VeloxColors.Obsidian,
    secondaryContainer = VeloxColors.SlateElevated,
    onSecondaryContainer = VeloxColors.TextPrimary,
    tertiary = VeloxColors.Emerald,
    onTertiary = VeloxColors.Obsidian,
    tertiaryContainer = VeloxColors.EmeraldContainer,
    onTertiaryContainer = VeloxColors.EmeraldOnContainer,
    background = VeloxColors.Obsidian,
    onBackground = VeloxColors.TextPrimary,
    surface = VeloxColors.SlateSurface,
    onSurface = VeloxColors.TextPrimary,
    surfaceVariant = VeloxColors.SlateElevated,
    onSurfaceVariant = VeloxColors.TextSecondary,
    surfaceContainerLow = VeloxColors.SlateSurface,
    surfaceContainer = VeloxColors.SlateContainer,
    surfaceContainerHigh = VeloxColors.SlateElevated,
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
