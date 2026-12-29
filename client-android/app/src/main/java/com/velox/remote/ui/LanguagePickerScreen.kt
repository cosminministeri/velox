package com.velox.remote.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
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
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.velox.remote.i18n.I18n
import com.velox.remote.ui.theme.FluentGlassElevatedFillBrush
import com.velox.remote.ui.theme.FluentGlassFillBrush
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.ObsidianCanvasBrush
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxCtaGradient

/**
 * Full-screen first-launch language picker styled in Fluent Glass.
 * Pre-selects [I18n.suggestedLanguage] and persists the user's choice on confirm.
 */
@Composable
fun LanguagePickerScreen(
    onLanguageSelected: (I18n.Lang) -> Unit,
    modifier: Modifier = Modifier,
) {
    val initialLang = remember { I18n.suggestedLanguage() }
    var selectedCode by rememberSaveable { mutableStateOf(initialLang.code) }
    val selectedLang = I18n.Lang.fromCode(selectedCode) ?: initialLang

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(ObsidianCanvasBrush)
            .drawBehind {
                if (size.width <= 0f || size.height <= 0f) return@drawBehind
                drawRect(
                    brush = Brush.radialGradient(
                        colors = listOf(
                            VeloxColors.Cyan.copy(alpha = 0.11f),
                            VeloxColors.Cyan.copy(alpha = 0.025f),
                            Color.Transparent,
                        ),
                        center = Offset(size.width * 0.16f, size.height * 0.08f),
                        radius = maxOf(size.width, size.height) * 0.64f,
                    ),
                )
                drawRect(
                    brush = Brush.radialGradient(
                        colors = listOf(
                            VeloxColors.HyperBlue.copy(alpha = 0.10f),
                            VeloxColors.Violet.copy(alpha = 0.03f),
                            Color.Transparent,
                        ),
                        center = Offset(size.width * 0.88f, size.height * 0.14f),
                        radius = maxOf(size.width, size.height) * 0.56f,
                    ),
                )
            },
        contentAlignment = Alignment.Center,
    ) {
        Column(
            modifier = Modifier
                .safeDrawingPadding()
                .widthIn(max = 460.dp)
                .fillMaxSize()
                .padding(horizontal = 24.dp, vertical = 22.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Column(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState()),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
            ) {
                // Fluent Glass brand badge + Velox title
                Surface(
                    shape = RoundedCornerShape(18.dp),
                    color = VeloxColors.GlassBase.copy(alpha = 0.80f),
                    border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
                ) {
                    Row(
                        modifier = Modifier
                            .background(FluentGlassElevatedFillBrush)
                            .padding(horizontal = 16.dp, vertical = 9.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Canvas(modifier = Modifier.size(18.dp)) {
                            val vPath = Path().apply {
                                moveTo(size.width * 0.14f, size.height * 0.20f)
                                lineTo(size.width * 0.50f, size.height * 0.82f)
                                lineTo(size.width * 0.86f, size.height * 0.20f)
                            }
                            drawPath(
                                path = vPath,
                                color = VeloxColors.Cyan,
                                style = Stroke(
                                    width = 2.6.dp.toPx(),
                                    cap = StrokeCap.Round,
                                    join = StrokeJoin.Round,
                                ),
                            )
                        }
                        Text(
                            text = "Velox",
                            style = MaterialTheme.typography.titleMedium.copy(
                                fontWeight = FontWeight.Bold,
                                letterSpacing = 0.4.sp,
                            ),
                            color = VeloxColors.CyanOnContainer,
                            maxLines = 1,
                        )
                    }
                }

                Spacer(modifier = Modifier.height(24.dp))

                Text(
                    text = "Scegli la lingua / Choose your language",
                    style = MaterialTheme.typography.headlineMedium.copy(
                        fontSize = 24.sp,
                        lineHeight = 31.sp,
                    ),
                    color = VeloxColors.TextPrimary,
                    textAlign = TextAlign.Center,
                )

                Spacer(modifier = Modifier.height(10.dp))

                Text(
                    text = "Puoi cambiarla in qualsiasi momento nelle Impostazioni · You can change it anytime in Settings",
                    style = MaterialTheme.typography.bodyMedium,
                    color = VeloxColors.TextSecondary,
                    textAlign = TextAlign.Center,
                )

                Spacer(modifier = Modifier.height(30.dp))

                Column(
                    modifier = Modifier.fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(14.dp),
                ) {
                    LanguageOptionCard(
                        codeBadge = "IT",
                        title = "Italiano",
                        subtitle = "Italia · Interfaccia in italiano",
                        isSelected = selectedLang == I18n.Lang.IT,
                        onClick = { selectedCode = I18n.Lang.IT.code },
                    )

                    LanguageOptionCard(
                        codeBadge = "EN",
                        title = "English",
                        subtitle = "International · English interface",
                        isSelected = selectedLang == I18n.Lang.EN,
                        onClick = { selectedCode = I18n.Lang.EN.code },
                    )
                }

                Spacer(modifier = Modifier.height(18.dp))
            }

            Spacer(modifier = Modifier.height(14.dp))

            // Primary bottom CTA synced with currently selected language card
            val ctaLabel = if (selectedLang == I18n.Lang.IT) "Continua" else "Continue"
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 56.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(VeloxCtaGradient)
                    .border(1.dp, VeloxColors.GlassHighlight, RoundedCornerShape(16.dp))
                    .clickable(role = Role.Button) {
                        onLanguageSelected(selectedLang)
                    }
                    .padding(horizontal = 20.dp, vertical = 16.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = ctaLabel,
                    style = MaterialTheme.typography.labelLarge.copy(
                        fontWeight = FontWeight.Bold,
                        fontSize = 16.sp,
                    ),
                    color = VeloxColors.CyanDeep,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
private fun LanguageOptionCard(
    codeBadge: String,
    title: String,
    subtitle: String,
    isSelected: Boolean,
    onClick: () -> Unit,
) {
    val cardBaseColor by animateColorAsState(
        targetValue = if (isSelected) {
            VeloxColors.CyanContainer.copy(alpha = 0.74f)
        } else {
            VeloxColors.GlassBase.copy(alpha = 0.78f)
        },
        animationSpec = tween(durationMillis = 160),
        label = "lang_card_bg",
    )
    val borderWidth by animateDpAsState(
        targetValue = if (isSelected) 1.4.dp else 1.dp,
        animationSpec = tween(durationMillis = 160),
        label = "lang_card_border_w",
    )
    val badgeBg by animateColorAsState(
        targetValue = if (isSelected) {
            VeloxColors.Cyan.copy(alpha = 0.20f)
        } else {
            VeloxColors.GlassBase.copy(alpha = 0.88f)
        },
        animationSpec = tween(durationMillis = 160),
        label = "lang_badge_bg",
    )
    val badgeBorder by animateColorAsState(
        targetValue = if (isSelected) VeloxColors.Cyan else VeloxColors.GlassBorderTop,
        animationSpec = tween(durationMillis = 160),
        label = "lang_badge_border",
    )
    val badgeTextColor by animateColorAsState(
        targetValue = if (isSelected) VeloxColors.Cyan else VeloxColors.TextSecondary,
        animationSpec = tween(durationMillis = 160),
        label = "lang_badge_text",
    )
    val titleColor by animateColorAsState(
        targetValue = if (isSelected) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary,
        animationSpec = tween(durationMillis = 160),
        label = "lang_title_color",
    )
    val radioBg by animateColorAsState(
        targetValue = if (isSelected) VeloxColors.Cyan else Color.Transparent,
        animationSpec = tween(durationMillis = 160),
        label = "lang_radio_bg",
    )

    Surface(
        onClick = onClick,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 82.dp)
            .semantics {
                selected = isSelected
                role = Role.RadioButton
            },
        shape = RoundedCornerShape(20.dp),
        color = cardBaseColor,
        border = BorderStroke(
            width = borderWidth,
            brush = if (isSelected) GlassCardBorderActiveBrush else GlassCardBorderBrush,
        ),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(if (isSelected) FluentGlassElevatedFillBrush else FluentGlassFillBrush)
                .padding(horizontal = 18.dp, vertical = 18.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Surface(
                modifier = Modifier.size(46.dp),
                shape = RoundedCornerShape(13.dp),
                color = badgeBg,
                border = BorderStroke(width = 1.dp, color = badgeBorder),
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Text(
                        text = codeBadge,
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                        color = badgeTextColor,
                        maxLines = 1,
                    )
                }
            }

            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(3.dp),
            ) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleMedium.copy(
                        fontWeight = FontWeight.Bold,
                        fontSize = 17.sp,
                    ),
                    color = titleColor,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (isSelected) {
                        VeloxColors.CyanOnContainer.copy(alpha = 0.82f)
                    } else {
                        VeloxColors.TextSecondary
                    },
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }

            // Selection check / radio indicator
            Box(
                modifier = Modifier
                    .size(24.dp)
                    .clip(CircleShape)
                    .background(radioBg),
                contentAlignment = Alignment.Center,
            ) {
                if (!isSelected) {
                    Canvas(modifier = Modifier.fillMaxSize()) {
                        drawCircle(
                            color = VeloxColors.GlassBorderTop,
                            style = Stroke(width = 1.5.dp.toPx()),
                        )
                    }
                }
                androidx.compose.animation.AnimatedVisibility(
                    visible = isSelected,
                    enter = fadeIn(tween(160)) + scaleIn(tween(160), initialScale = 0.96f),
                    exit = fadeOut(tween(130)) + scaleOut(tween(130), targetScale = 0.96f),
                ) {
                    Canvas(modifier = Modifier.size(14.dp)) {
                        val checkPath = Path().apply {
                            moveTo(size.width * 0.16f, size.height * 0.52f)
                            lineTo(size.width * 0.42f, size.height * 0.78f)
                            lineTo(size.width * 0.86f, size.height * 0.24f)
                        }
                        drawPath(
                            path = checkPath,
                            color = VeloxColors.CyanDeep,
                            style = Stroke(
                                width = 2.4.dp.toPx(),
                                cap = StrokeCap.Round,
                                join = StrokeJoin.Round,
                            ),
                        )
                    }
                }
            }
        }
    }
}
