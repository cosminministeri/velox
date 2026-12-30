package com.velox.remote.ui.theme

import android.content.Context
import android.content.res.Configuration
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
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
import com.velox.remote.bridge.VeloxPrefs
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** Persisted UI appearance configuration shared across MainActivity and Settings. */
@Immutable
data class VeloxAppearanceConfig(
    val themeMode: String = VeloxPrefs.THEME_DARK,
    val styleMode: String = VeloxPrefs.STYLE_GLASS,
    val accentColor: String = VeloxPrefs.ACCENT_SKY,
)

/** Accent swatch metadata for the 6 flagship Velox accents. */
@Immutable
data class AetherAccentSpec(
    val key: String,
    val labelIt: String,
    val labelEn: String,
    val primary: Color,
    val secondary: Color,
    val lightPrimary: Color,
    val lightSecondary: Color,
    val bloom: Color,
    val darkContainer: Color,
    val darkOnContainer: Color,
    val lightOnContainer: Color,
    val lightContainer: Color,
)

val AetherAccentCatalog: List<AetherAccentSpec> = listOf(
    AetherAccentSpec(
        key = VeloxPrefs.ACCENT_SKY,
        labelIt = "Sky",
        labelEn = "Sky",
        primary = Color(0xFF6EB5FF),
        secondary = Color(0xFF5CA6FA),
        lightPrimary = Color(0xFF0A66D6),
        lightSecondary = Color(0xFF0052B4),
        bloom = Color(0xFF0A84FF),
        darkContainer = Color(0xFF223044),
        darkOnContainer = Color(0xFFEAF3FF),
        lightOnContainer = Color(0xFF0A4E9E),
        lightContainer = Color(0xFFE1EFFD),
    ),
    AetherAccentSpec(
        key = VeloxPrefs.ACCENT_INDIGO,
        labelIt = "Indigo",
        labelEn = "Indigo",
        primary = Color(0xFF818CF8),
        secondary = Color(0xFF6366F1),
        lightPrimary = Color(0xFF4F46E5),
        lightSecondary = Color(0xFF4338CA),
        bloom = Color(0xFF6366F1),
        darkContainer = Color(0xFF252645),
        darkOnContainer = Color(0xFFECEEFF),
        lightOnContainer = Color(0xFF3730A3),
        lightContainer = Color(0xFFE7E9FE),
    ),
    AetherAccentSpec(
        key = VeloxPrefs.ACCENT_EMERALD,
        labelIt = "Emerald",
        labelEn = "Emerald",
        primary = Color(0xFF34D399),
        secondary = Color(0xFF10B981),
        lightPrimary = Color(0xFF059669),
        lightSecondary = Color(0xFF047857),
        bloom = Color(0xFF10B981),
        darkContainer = Color(0xFF183329),
        darkOnContainer = Color(0xFFD9FCEB),
        lightOnContainer = Color(0xFF065F46),
        lightContainer = Color(0xFFDDF7EC),
    ),
    AetherAccentSpec(
        key = VeloxPrefs.ACCENT_AMBER,
        labelIt = "Amber",
        labelEn = "Amber",
        primary = Color(0xFFFBBF24),
        secondary = Color(0xFFF59E0B),
        lightPrimary = Color(0xFFB45309),
        lightSecondary = Color(0xFF92400E),
        bloom = Color(0xFFF59E0B),
        darkContainer = Color(0xFF362A14),
        darkOnContainer = Color(0xFFFFF3CC),
        lightOnContainer = Color(0xFF92400E),
        lightContainer = Color(0xFFFEF3D0),
    ),
    AetherAccentSpec(
        key = VeloxPrefs.ACCENT_ROSE,
        labelIt = "Rose",
        labelEn = "Rose",
        primary = Color(0xFFFB7185),
        secondary = Color(0xFFF43F5E),
        lightPrimary = Color(0xFFE11D48),
        lightSecondary = Color(0xFFBE123C),
        bloom = Color(0xFFF43F5E),
        darkContainer = Color(0xFF381E25),
        darkOnContainer = Color(0xFFFFE4E8),
        lightOnContainer = Color(0xFF9F1239),
        lightContainer = Color(0xFFFEE4E8),
    ),
    AetherAccentSpec(
        key = VeloxPrefs.ACCENT_VIOLET,
        labelIt = "Violet",
        labelEn = "Violet",
        primary = Color(0xFFC084FC),
        secondary = Color(0xFFA855F7),
        lightPrimary = Color(0xFF7C3AED),
        lightSecondary = Color(0xFF6D28D9),
        bloom = Color(0xFFA855F7),
        darkContainer = Color(0xFF2F2040),
        darkOnContainer = Color(0xFFF5E8FF),
        lightOnContainer = Color(0xFF6B21A8),
        lightContainer = Color(0xFFF2E5FE),
    ),
)

fun resolveAccentSpec(key: String): AetherAccentSpec {
    val normalized = VeloxPrefs.normalizeUiAccentColor(key)
    return AetherAccentCatalog.firstOrNull { it.key == normalized } ?: AetherAccentCatalog.first()
}

/**
 * Reactive store for UI appearance (`themeMode`, `styleMode`, `accentColor`, `isSystemDark`).
 * Zero polling, zero idle overhead, and zero synchronous state writes during composition:
 * [activePaletteState] is derived reactively via [derivedStateOf].
 */
object VeloxThemeStore {
    private val _config = MutableStateFlow(VeloxAppearanceConfig())
    val config: StateFlow<VeloxAppearanceConfig> = _config.asStateFlow()

    private val _appearanceState = mutableStateOf(VeloxAppearanceConfig())
    private val _systemDarkState = mutableStateOf(true)

    internal val activePaletteState: State<AetherPalette> = derivedStateOf {
        val cfg = _appearanceState.value
        val resolvedDark = when (VeloxPrefs.normalizeUiThemeMode(cfg.themeMode)) {
            VeloxPrefs.THEME_LIGHT -> false
            VeloxPrefs.THEME_SYSTEM -> _systemDarkState.value
            else -> true
        }
        val resolvedGlass = VeloxPrefs.normalizeUiStyleMode(cfg.styleMode) == VeloxPrefs.STYLE_GLASS
        val resolvedAccent = VeloxPrefs.normalizeUiAccentColor(cfg.accentColor)
        buildAetherPalette(
            isDark = resolvedDark,
            isGlass = resolvedGlass,
            accentKey = resolvedAccent,
        )
    }

    fun isEffectiveDark(themeMode: String = _config.value.themeMode): Boolean =
        when (VeloxPrefs.normalizeUiThemeMode(themeMode)) {
            VeloxPrefs.THEME_LIGHT -> false
            VeloxPrefs.THEME_SYSTEM -> _systemDarkState.value
            else -> true
        }

    fun init(context: Context) {
        val systemDark =
            (context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
                Configuration.UI_MODE_NIGHT_YES
        val loaded = VeloxAppearanceConfig(
            themeMode = VeloxPrefs.getUiThemeMode(context),
            styleMode = VeloxPrefs.getUiStyleMode(context),
            accentColor = VeloxPrefs.getUiAccentColor(context),
        )
        _systemDarkState.value = systemDark
        _appearanceState.value = loaded
        _config.value = loaded
    }

    fun updateSystemDark(isDark: Boolean) {
        if (_systemDarkState.value != isDark) {
            _systemDarkState.value = isDark
        }
    }

    fun setThemeMode(context: Context, mode: String) {
        val saved = VeloxPrefs.setUiThemeMode(context, mode)
        val updated = _config.value.copy(themeMode = saved)
        _appearanceState.value = updated
        _config.value = updated
    }

    fun setStyleMode(context: Context, style: String) {
        val saved = VeloxPrefs.setUiStyleMode(context, style)
        val updated = _config.value.copy(styleMode = saved)
        _appearanceState.value = updated
        _config.value = updated
    }

    fun setAccentColor(context: Context, accent: String) {
        val saved = VeloxPrefs.setUiAccentColor(context, accent)
        val updated = _config.value.copy(accentColor = saved)
        _appearanceState.value = updated
        _config.value = updated
    }
}

/**
 * Complete resolved Aether palette for a given `(isDark, isGlass, accent)` combination.
 * Pre-allocates all brushes once per theme change so rendering stays 0-allocation per frame.
 */
@Immutable
data class AetherPalette(
    val isDark: Boolean,
    val isGlass: Boolean,
    val accentSpec: AetherAccentSpec,
    val obsidian: Color,
    val glassBase: Color,
    val glassSheen: Color,
    val glassElevatedSheen: Color,
    val glassCardTranslucent: Color,
    val glassCard: Color,
    val slateContainer: Color,
    val elevatedSurface: Color,
    val inputSurface: Color,
    val glassBorderTop: Color,
    val glassBorderMid: Color,
    val glassBorderBottom: Color,
    val slateBorder: Color,
    val slateBorderSubtle: Color,
    val luminousTopRim: Color,
    val glassHighlight: Color,
    val cyan: Color,
    val hyperBlue: Color,
    val sky: Color,
    val cyanDeep: Color,
    val cyanContainer: Color,
    val cyanBorder: Color,
    val cyanOnContainer: Color,
    val cyanGlow: Color,
    val violet: Color,
    val violetContainer: Color,
    val violetBorder: Color,
    val violetOnContainer: Color,
    val indigo: Color,
    val indigoContainer: Color,
    val indigoBorder: Color,
    val textPrimary: Color,
    val textSecondary: Color,
    val textMuted: Color,
    val emerald: Color,
    val emeraldGlow: Color,
    val emeraldContainer: Color,
    val emeraldBorder: Color,
    val emeraldOnContainer: Color,
    val amber: Color,
    val amberContainer: Color,
    val amberBorder: Color,
    val rose: Color,
    val roseContainer: Color,
    val roseBorder: Color,
    val roseOnContainer: Color,
    val activePillFill: Color,
    val activePillBorder: Color,
    val bloomPrimary: Color,
    val bloomSecondary: Color,
    val showBlooms: Boolean,
    val canvasBrush: Brush,
    val glassFillBrush: Brush,
    val glassElevatedFillBrush: Brush,
    val ctaGradient: Brush,
    val ctaDisabledGradient: Brush,
    val glassCardBorderBrush: Brush,
    val glassCardBorderActiveBrush: Brush,
    val desktopIconGradient: Brush,
    val mobileIconGradient: Brush,
    val colorScheme: ColorScheme,
)

fun buildAetherPalette(
    isDark: Boolean,
    isGlass: Boolean,
    accentKey: String,
): AetherPalette {
    val accent = resolveAccentSpec(accentKey)
    val accentPrimary = accent.primary
    val accentSecondary = accent.secondary
    val accentBloom = accent.bloom

    if (isDark) {
        val obsidian = Color(0xFF151518)
        val glassBase = if (isGlass) Color(0xFF1C1C22) else Color(0xFF1E1F25)
        val glassSheen = if (isGlass) Color(0xFFEBF2FF).copy(alpha = 0.062f) else Color.Transparent
        val glassElevatedSheen = if (isGlass) Color(0xFFEBF2FF).copy(alpha = 0.095f) else Color.Transparent
        val glassCardTranslucent = if (isGlass) Color(0xD91C1C22) else Color(0xFF202128)
        val glassCard = Color(0xFF21222A)
        val slateContainer = Color(0xFF1A1B20)
        val elevatedSurface = Color(0xFF23242B)
        val inputSurface = Color(0xFF232327)
        val borderTop = if (isGlass) Color.White.copy(alpha = 0.14f) else Color.White.copy(alpha = 0.09f)
        val borderMid = if (isGlass) Color.White.copy(alpha = 0.06f) else Color.White.copy(alpha = 0.08f)
        val borderBottom = if (isGlass) Color.White.copy(alpha = 0.03f) else Color.White.copy(alpha = 0.07f)
        val slateBorder = Color(0xFF2F313B)
        val slateBorderSubtle = Color(0xFF25262E)
        val glassHighlight = Color.White.copy(alpha = 0.24f)
        val cyanDeep = Color(0xFF101114)
        val cyanContainer = accent.darkContainer
        val cyanBorder = accentPrimary.copy(alpha = 0.45f)
        val cyanOnContainer = accent.darkOnContainer
        val cyanGlow = accentBloom.copy(alpha = 0.14f)
        val violet = Color(0xFFBF5AF2)
        val violetContainer = Color(0xFF2D1E38)
        val violetBorder = violet.copy(alpha = 0.42f)
        val violetOnContainer = Color(0xFFF3E2FF)
        val indigo = Color(0xFF5E5CE6)
        val indigoContainer = Color(0xFF20203A)
        val indigoBorder = indigo.copy(alpha = 0.42f)
        val textPrimary = Color(0xFFF5F5F7)
        val textSecondary = Color(0xFFA1A1A6)
        val textMuted = Color(0xFF8E8E93)
        val emerald = Color(0xFF32D74B)
        val emeraldGlow = emerald.copy(alpha = 0.34f)
        val emeraldContainer = Color(0xFF172C1E)
        val emeraldBorder = emerald.copy(alpha = 0.38f)
        val emeraldOnContainer = Color(0xFFD5FCE0)
        val amber = Color(0xFFFF9F0A)
        val amberContainer = Color(0xFF322514)
        val amberBorder = amber.copy(alpha = 0.40f)
        val rose = Color(0xFFFF453A)
        val roseContainer = Color(0xFF341B1C)
        val roseBorder = rose.copy(alpha = 0.44f)
        val roseOnContainer = Color(0xFFFFD8D5)
        val activePillFill = accentPrimary.copy(alpha = 0.22f)
        val activePillBorder = accentPrimary.copy(alpha = 0.48f)

        val glassFillBrush = if (isGlass) {
            Brush.verticalGradient(
                colors = listOf(
                    Color(0xFFEBF2FF).copy(alpha = 0.072f),
                    Color(0xFFEBF2FF).copy(alpha = 0.062f),
                    Color(0xFFEBF2FF).copy(alpha = 0.044f),
                ),
            )
        } else {
            Brush.verticalGradient(colors = listOf(Color.Transparent, Color.Transparent))
        }
        val glassElevatedFillBrush = if (isGlass) {
            Brush.verticalGradient(
                colors = listOf(
                    Color(0xFFEBF2FF).copy(alpha = 0.112f),
                    Color(0xFFEBF2FF).copy(alpha = 0.095f),
                    Color(0xFFEBF2FF).copy(alpha = 0.072f),
                ),
            )
        } else {
            Brush.verticalGradient(colors = listOf(Color.Transparent, Color.Transparent))
        }

        val scheme = darkColorScheme(
            primary = accentPrimary,
            onPrimary = cyanDeep,
            primaryContainer = cyanContainer,
            onPrimaryContainer = cyanOnContainer,
            secondary = textSecondary,
            onSecondary = obsidian,
            secondaryContainer = elevatedSurface,
            onSecondaryContainer = textPrimary,
            tertiary = emerald,
            onTertiary = cyanDeep,
            tertiaryContainer = emeraldContainer,
            onTertiaryContainer = emeraldOnContainer,
            background = obsidian,
            onBackground = textPrimary,
            surface = glassCard,
            onSurface = textPrimary,
            surfaceVariant = elevatedSurface,
            onSurfaceVariant = textSecondary,
            surfaceContainerLow = glassCard,
            surfaceContainer = slateContainer,
            surfaceContainerHigh = elevatedSurface,
            outline = slateBorder,
            outlineVariant = slateBorderSubtle,
            error = rose,
            onError = cyanDeep,
            errorContainer = roseContainer,
            onErrorContainer = roseOnContainer,
        )

        return AetherPalette(
            isDark = true,
            isGlass = isGlass,
            accentSpec = accent,
            obsidian = obsidian,
            glassBase = glassBase,
            glassSheen = glassSheen,
            glassElevatedSheen = glassElevatedSheen,
            glassCardTranslucent = glassCardTranslucent,
            glassCard = glassCard,
            slateContainer = slateContainer,
            elevatedSurface = elevatedSurface,
            inputSurface = inputSurface,
            glassBorderTop = borderTop,
            glassBorderMid = borderMid,
            glassBorderBottom = borderBottom,
            slateBorder = slateBorder,
            slateBorderSubtle = slateBorderSubtle,
            luminousTopRim = borderTop,
            glassHighlight = glassHighlight,
            cyan = accentPrimary,
            hyperBlue = accentBloom,
            sky = accentSecondary,
            cyanDeep = cyanDeep,
            cyanContainer = cyanContainer,
            cyanBorder = cyanBorder,
            cyanOnContainer = cyanOnContainer,
            cyanGlow = cyanGlow,
            violet = violet,
            violetContainer = violetContainer,
            violetBorder = violetBorder,
            violetOnContainer = violetOnContainer,
            indigo = indigo,
            indigoContainer = indigoContainer,
            indigoBorder = indigoBorder,
            textPrimary = textPrimary,
            textSecondary = textSecondary,
            textMuted = textMuted,
            emerald = emerald,
            emeraldGlow = emeraldGlow,
            emeraldContainer = emeraldContainer,
            emeraldBorder = emeraldBorder,
            emeraldOnContainer = emeraldOnContainer,
            amber = amber,
            amberContainer = amberContainer,
            amberBorder = amberBorder,
            rose = rose,
            roseContainer = roseContainer,
            roseBorder = roseBorder,
            roseOnContainer = roseOnContainer,
            activePillFill = activePillFill,
            activePillBorder = activePillBorder,
            bloomPrimary = accentBloom,
            bloomSecondary = indigo,
            showBlooms = isGlass,
            canvasBrush = Brush.verticalGradient(
                colors = listOf(Color(0xFF151518), Color(0xFF17171C), Color(0xFF151518)),
            ),
            glassFillBrush = glassFillBrush,
            glassElevatedFillBrush = glassElevatedFillBrush,
            ctaGradient = Brush.verticalGradient(colors = listOf(accentPrimary, accentSecondary)),
            ctaDisabledGradient = Brush.verticalGradient(
                colors = listOf(accentPrimary.copy(alpha = 0.38f), accentSecondary.copy(alpha = 0.38f)),
            ),
            glassCardBorderBrush = Brush.verticalGradient(colors = listOf(borderTop, borderMid, borderBottom)),
            glassCardBorderActiveBrush = Brush.verticalGradient(
                colors = listOf(
                    accentPrimary.copy(alpha = 0.45f),
                    Color.White.copy(alpha = 0.12f),
                    accentPrimary.copy(alpha = 0.14f),
                ),
            ),
            desktopIconGradient = Brush.linearGradient(
                colors = listOf(accentBloom.copy(alpha = 0.24f), indigo.copy(alpha = 0.22f)),
            ),
            mobileIconGradient = Brush.linearGradient(
                colors = listOf(violet.copy(alpha = 0.24f), indigo.copy(alpha = 0.22f)),
            ),
            colorScheme = scheme,
        )
    }

    // Light + Aether Glass / Light + Simple
    val lightPrimary = accent.lightPrimary
    val lightSecondary = accent.lightSecondary
    val canvas = Color(0xFFF3F5FA)
    val cardWhite = Color(0xFFFFFFFF)
    val glassBase = if (isGlass) cardWhite.copy(alpha = 0.84f) else cardWhite
    val glassSheen = if (isGlass) cardWhite.copy(alpha = 0.35f) else Color.Transparent
    val glassElevatedSheen = if (isGlass) cardWhite.copy(alpha = 0.52f) else Color.Transparent
    val glassCardTranslucent = if (isGlass) cardWhite.copy(alpha = 0.88f) else cardWhite
    val glassCard = cardWhite
    val slateContainer = Color(0xFFE9EDF5)
    val elevatedSurface = Color(0xFFF8FAFE)
    val inputSurface = Color(0xFFFFFFFF)
    val ink = Color(0xFF111318)
    val borderCrisp = ink.copy(alpha = 0.10f)
    val borderTop = if (isGlass) cardWhite.copy(alpha = 0.90f) else borderCrisp
    val borderMid = borderCrisp
    val borderBottom = ink.copy(alpha = 0.08f)
    val slateBorder = Color(0xFFD5DCE8)
    val slateBorderSubtle = Color(0xFFE3E8F2)
    val glassHighlight = cardWhite.copy(alpha = 0.80f)
    val cyanDeep = Color.White
    val cyanContainer = accent.lightContainer
    val cyanBorder = lightPrimary.copy(alpha = 0.45f)
    val cyanOnContainer = accent.lightOnContainer
    val cyanGlow = lightPrimary.copy(alpha = 0.10f)
    val violet = Color(0xFF7E22CE)
    val violetContainer = Color(0xFFF3E6FC)
    val violetBorder = violet.copy(alpha = 0.36f)
    val violetOnContainer = Color(0xFF5B1B8A)
    val indigo = Color(0xFF4F46E5)
    val indigoContainer = Color(0xFFE8E9FD)
    val indigoBorder = indigo.copy(alpha = 0.36f)
    val textPrimary = ink
    val textSecondary = Color(0xFF4A5162)
    val textMuted = Color(0xFF6B7280)
    val emerald = Color(0xFF15803D)
    val emeraldGlow = emerald.copy(alpha = 0.24f)
    val emeraldContainer = Color(0xFFDCFCE7)
    val emeraldBorder = emerald.copy(alpha = 0.38f)
    val emeraldOnContainer = Color(0xFF14532D)
    val amber = Color(0xFFB45309)
    val amberContainer = Color(0xFFFEF3C7)
    val amberBorder = amber.copy(alpha = 0.42f)
    val rose = Color(0xFFDC2626)
    val roseContainer = Color(0xFFFEE2E2)
    val roseBorder = rose.copy(alpha = 0.40f)
    val roseOnContainer = Color(0xFF7F1D1D)
    val activePillFill = lightPrimary.copy(alpha = 0.14f)
    val activePillBorder = lightPrimary.copy(alpha = 0.40f)

    val glassFillBrush = if (isGlass) {
        Brush.verticalGradient(
            colors = listOf(
                cardWhite.copy(alpha = 0.44f),
                cardWhite.copy(alpha = 0.22f),
                cardWhite.copy(alpha = 0.10f),
            ),
        )
    } else {
        Brush.verticalGradient(colors = listOf(Color.Transparent, Color.Transparent))
    }
    val glassElevatedFillBrush = if (isGlass) {
        Brush.verticalGradient(
            colors = listOf(
                cardWhite.copy(alpha = 0.62f),
                cardWhite.copy(alpha = 0.36f),
                cardWhite.copy(alpha = 0.18f),
            ),
        )
    } else {
        Brush.verticalGradient(colors = listOf(Color.Transparent, Color.Transparent))
    }

    val scheme = lightColorScheme(
        primary = lightPrimary,
        onPrimary = cyanDeep,
        primaryContainer = cyanContainer,
        onPrimaryContainer = cyanOnContainer,
        secondary = textSecondary,
        onSecondary = cardWhite,
        secondaryContainer = slateContainer,
        onSecondaryContainer = textPrimary,
        tertiary = emerald,
        onTertiary = cardWhite,
        tertiaryContainer = emeraldContainer,
        onTertiaryContainer = emeraldOnContainer,
        background = canvas,
        onBackground = textPrimary,
        surface = cardWhite,
        onSurface = textPrimary,
        surfaceVariant = slateContainer,
        onSurfaceVariant = textSecondary,
        surfaceContainerLow = elevatedSurface,
        surfaceContainer = slateContainer,
        surfaceContainerHigh = cardWhite,
        outline = slateBorder,
        outlineVariant = slateBorderSubtle,
        error = rose,
        onError = cardWhite,
        errorContainer = roseContainer,
        onErrorContainer = roseOnContainer,
    )

    return AetherPalette(
        isDark = false,
        isGlass = isGlass,
        accentSpec = accent,
        obsidian = canvas,
        glassBase = glassBase,
        glassSheen = glassSheen,
        glassElevatedSheen = glassElevatedSheen,
        glassCardTranslucent = glassCardTranslucent,
        glassCard = glassCard,
        slateContainer = slateContainer,
        elevatedSurface = elevatedSurface,
        inputSurface = inputSurface,
        glassBorderTop = borderCrisp,
        glassBorderMid = borderCrisp,
        glassBorderBottom = borderBottom,
        slateBorder = slateBorder,
        slateBorderSubtle = slateBorderSubtle,
        luminousTopRim = borderTop,
        glassHighlight = glassHighlight,
        cyan = lightPrimary,
        hyperBlue = lightSecondary,
        sky = lightSecondary,
        cyanDeep = cyanDeep,
        cyanContainer = cyanContainer,
        cyanBorder = cyanBorder,
        cyanOnContainer = cyanOnContainer,
        cyanGlow = cyanGlow,
        violet = violet,
        violetContainer = violetContainer,
        violetBorder = violetBorder,
        violetOnContainer = violetOnContainer,
        indigo = indigo,
        indigoContainer = indigoContainer,
        indigoBorder = indigoBorder,
        textPrimary = textPrimary,
        textSecondary = textSecondary,
        textMuted = textMuted,
        emerald = emerald,
        emeraldGlow = emeraldGlow,
        emeraldContainer = emeraldContainer,
        emeraldBorder = emeraldBorder,
        emeraldOnContainer = emeraldOnContainer,
        amber = amber,
        amberContainer = amberContainer,
        amberBorder = amberBorder,
        rose = rose,
        roseContainer = roseContainer,
        roseBorder = roseBorder,
        roseOnContainer = roseOnContainer,
        activePillFill = activePillFill,
        activePillBorder = activePillBorder,
        bloomPrimary = accentBloom,
        bloomSecondary = indigo,
        showBlooms = isGlass,
        canvasBrush = Brush.verticalGradient(
            colors = listOf(Color(0xFFF3F5FA), Color(0xFFEEF2F8), Color(0xFFF3F5FA)),
        ),
        glassFillBrush = glassFillBrush,
        glassElevatedFillBrush = glassElevatedFillBrush,
        ctaGradient = Brush.verticalGradient(colors = listOf(lightPrimary, lightSecondary)),
        ctaDisabledGradient = Brush.verticalGradient(
            colors = listOf(lightPrimary.copy(alpha = 0.40f), lightSecondary.copy(alpha = 0.40f)),
        ),
        glassCardBorderBrush = Brush.verticalGradient(colors = listOf(borderCrisp, borderCrisp, borderBottom)),
        glassCardBorderActiveBrush = Brush.verticalGradient(
            colors = listOf(
                lightPrimary.copy(alpha = 0.55f),
                borderCrisp,
                lightPrimary.copy(alpha = 0.22f),
            ),
        ),
        desktopIconGradient = Brush.linearGradient(
            colors = listOf(lightPrimary.copy(alpha = 0.16f), indigo.copy(alpha = 0.14f)),
        ),
        mobileIconGradient = Brush.linearGradient(
            colors = listOf(violet.copy(alpha = 0.16f), indigo.copy(alpha = 0.14f)),
        ),
        colorScheme = scheme,
    )
}

private val DefaultDarkGlassPalette: AetherPalette = buildAetherPalette(
    isDark = true,
    isGlass = true,
    accentKey = VeloxPrefs.ACCENT_SKY,
)

/** Derived snapshot-tracked active palette enabling zero-side-effect reactive theming across all screens. */
internal val ActiveAetherPalette: AetherPalette
    get() = VeloxThemeStore.activePaletteState.value

/** CompositionLocal exposing the full resolved [AetherPalette]. */
val LocalAetherPalette = staticCompositionLocalOf { DefaultDarkGlassPalette }

/**
 * Dynamic Aether Glass design tokens for Velox (100% aligned with Windows flagship `ui_d2d.rs`).
 *
 * All tokens resolve reactively against the active [AetherPalette] (Dark/Light, Glass/Simple,
 * and 6 Accent colors), preserving every existing symbol name with zero per-frame allocations.
 */
object VeloxColors {
    private val p: AetherPalette get() = ActiveAetherPalette

    val Obsidian: Color get() = p.obsidian
    val GlassBase: Color get() = p.glassBase
    val GlassSheen: Color get() = p.glassSheen
    val GlassElevatedSheen: Color get() = p.glassElevatedSheen
    val GlassCardTranslucent: Color get() = p.glassCardTranslucent

    val GlassCard: Color get() = p.glassCard
    val SlateSurface: Color get() = p.glassCard
    val SlateContainer: Color get() = p.slateContainer
    val ElevatedSurface: Color get() = p.elevatedSurface
    val SlateElevated: Color get() = p.elevatedSurface
    val InputSurface: Color get() = p.inputSurface

    val GlassBorderTop: Color get() = p.glassBorderTop
    val GlassBorderMid: Color get() = p.glassBorderMid
    val GlassBorderBottom: Color get() = p.glassBorderBottom
    val SlateBorder: Color get() = p.slateBorder
    val SlateBorderSubtle: Color get() = p.slateBorderSubtle
    val LuminousTopRim: Color get() = p.luminousTopRim
    val GlassHighlight: Color get() = p.glassHighlight

    val Cyan: Color get() = p.cyan
    val HyperBlue: Color get() = p.hyperBlue
    val Sky: Color get() = p.sky
    val CyanDeep: Color get() = p.cyanDeep
    val CyanContainer: Color get() = p.cyanContainer
    val CyanBorder: Color get() = p.cyanBorder
    val CyanOnContainer: Color get() = p.cyanOnContainer
    val CyanGlow: Color get() = p.cyanGlow

    val Violet: Color get() = p.violet
    val VioletContainer: Color get() = p.violetContainer
    val VioletBorder: Color get() = p.violetBorder
    val VioletOnContainer: Color get() = p.violetOnContainer

    val Indigo: Color get() = p.indigo
    val IndigoContainer: Color get() = p.indigoContainer
    val IndigoBorder: Color get() = p.indigoBorder

    val TextPrimary: Color get() = p.textPrimary
    val TextSecondary: Color get() = p.textSecondary
    val TextMuted: Color get() = p.textMuted

    val Emerald: Color get() = p.emerald
    val EmeraldGlow: Color get() = p.emeraldGlow
    val EmeraldContainer: Color get() = p.emeraldContainer
    val EmeraldBorder: Color get() = p.emeraldBorder
    val EmeraldOnContainer: Color get() = p.emeraldOnContainer

    val Amber: Color get() = p.amber
    val AmberContainer: Color get() = p.amberContainer
    val AmberBorder: Color get() = p.amberBorder

    val Rose: Color get() = p.rose
    val RoseContainer: Color get() = p.roseContainer
    val RoseBorder: Color get() = p.roseBorder
    val RoseOnContainer: Color get() = p.roseOnContainer
}

/** Consistent Aether Glass card geometry (`20.dp` matching Windows `ui_d2d.rs`). */
val AetherCardShape: RoundedCornerShape = RoundedCornerShape(20.dp)

/** Consistent Aether Glass pill geometry (`999.dp` for search bar, CTAs, chips & segmented tabs). */
val AetherPillShape: RoundedCornerShape = RoundedCornerShape(999.dp)

/** Active pill fill reactive to the chosen accent color. */
val AetherActivePillFill: Color get() = ActiveAetherPalette.activePillFill

/** Active pill border reactive to the chosen accent color. */
val AetherActivePillBorder: Color get() = ActiveAetherPalette.activePillBorder

/**
 * Continuous Aether Glass ambient backdrop reactive to Dark/Light, Glass/Simple, and Accent.
 *
 * Uses [drawWithCache] so radial brushes are rebuilt only when layout dimensions or palette
 * change (zero per-frame allocations, 0% idle overhead). In `Simple` style, radial blooms are
 * disabled cleanly for a flat, crisp canvas.
 */
fun Modifier.aetherGlassBackdrop(): Modifier = this.drawWithCache {
    val p = ActiveAetherPalette
    val w = size.width
    val h = size.height
    if (w <= 0f || h <= 0f) {
        return@drawWithCache onDrawBehind { drawRect(color = p.obsidian) }
    }
    if (!p.showBlooms) {
        return@drawWithCache onDrawBehind { drawRect(color = p.obsidian) }
    }
    val maxDim = maxOf(w, h)
    val primaryAlpha = if (p.isDark) 0.14f else 0.10f
    val primaryMidAlpha = if (p.isDark) 0.04f else 0.03f
    val secondaryAlpha = if (p.isDark) 0.11f else 0.08f
    val secondaryMidAlpha = if (p.isDark) 0.03f else 0.02f
    val topLeftGlow = Brush.radialGradient(
        colors = listOf(
            p.bloomPrimary.copy(alpha = primaryAlpha),
            p.bloomPrimary.copy(alpha = primaryMidAlpha),
            Color.Transparent,
        ),
        center = Offset(x = w * 0.12f, y = h * 0.06f),
        radius = (maxDim * 0.68f).coerceAtLeast(1f),
    )
    val bottomRightGlow = Brush.radialGradient(
        colors = listOf(
            p.bloomSecondary.copy(alpha = secondaryAlpha),
            p.bloomSecondary.copy(alpha = secondaryMidAlpha),
            Color.Transparent,
        ),
        center = Offset(x = w * 0.90f, y = h * 0.88f),
        radius = (maxDim * 0.66f).coerceAtLeast(1f),
    )
    onDrawBehind {
        drawRect(color = p.obsidian)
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

/** Vertical canvas gradient reactive to Dark/Light theme. */
val ObsidianCanvasBrush: Brush get() = ActiveAetherPalette.canvasBrush

/** Translucent Aether Glass card fill (transparent in Simple style). */
val FluentGlassFillBrush: Brush get() = ActiveAetherPalette.glassFillBrush

/** Elevated Aether Glass surface fill (transparent in Simple style). */
val FluentGlassElevatedFillBrush: Brush get() = ActiveAetherPalette.glassElevatedFillBrush

/** Primary CTA gradient reactive to the chosen accent color. */
val VeloxCtaGradient: Brush get() = ActiveAetherPalette.ctaGradient

/** Disabled CTA gradient matching CTA geometry without visual jump. */
val VeloxCtaDisabledGradient: Brush get() = ActiveAetherPalette.ctaDisabledGradient

/** Subtle 1dp card border reactive to Dark/Light and Glass/Simple. */
val GlassCardBorderBrush: Brush get() = ActiveAetherPalette.glassCardBorderBrush

/** Active / online card border reactive to the chosen accent color. */
val GlassCardBorderActiveBrush: Brush get() = ActiveAetherPalette.glassCardBorderActiveBrush

/** Luminous glass medallion gradient for Desktop / PC devices. */
val DesktopIconGradient: Brush get() = ActiveAetherPalette.desktopIconGradient

/** Luminous glass medallion gradient for Mobile / Android devices. */
val MobileIconGradient: Brush get() = ActiveAetherPalette.mobileIconGradient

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
fun VeloxTheme(
    themeMode: String = VeloxPrefs.THEME_DARK,
    styleMode: String = VeloxPrefs.STYLE_GLASS,
    accentColor: String = VeloxPrefs.ACCENT_SKY,
    content: @Composable () -> Unit,
) {
    val systemDark = isSystemInDarkTheme()
    SideEffect {
        VeloxThemeStore.updateSystemDark(systemDark)
    }

    val resolvedDark = when (VeloxPrefs.normalizeUiThemeMode(themeMode)) {
        VeloxPrefs.THEME_LIGHT -> false
        VeloxPrefs.THEME_SYSTEM -> systemDark
        else -> true
    }
    val resolvedGlass = VeloxPrefs.normalizeUiStyleMode(styleMode) == VeloxPrefs.STYLE_GLASS
    val resolvedAccent = VeloxPrefs.normalizeUiAccentColor(accentColor)

    val storePalette = VeloxThemeStore.activePaletteState.value
    val palette = remember(resolvedDark, resolvedGlass, resolvedAccent, storePalette) {
        if (storePalette.isDark == resolvedDark &&
            storePalette.isGlass == resolvedGlass &&
            storePalette.accentSpec.key == resolvedAccent
        ) {
            storePalette
        } else {
            buildAetherPalette(
                isDark = resolvedDark,
                isGlass = resolvedGlass,
                accentKey = resolvedAccent,
            )
        }
    }

    CompositionLocalProvider(LocalAetherPalette provides palette) {
        MaterialTheme(
            colorScheme = palette.colorScheme,
            typography = VeloxTypography,
            content = content,
        )
    }
}
