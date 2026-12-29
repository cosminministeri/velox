package com.velox.remote.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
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
import com.velox.remote.ui.theme.GlassCardBorderActiveBrush
import com.velox.remote.ui.theme.GlassCardBorderBrush
import com.velox.remote.ui.theme.ObsidianCanvasBrush
import com.velox.remote.ui.theme.VeloxColors
import com.velox.remote.ui.theme.VeloxCtaGradient

/**
 * Full-screen first-launch language picker matching Velox's Midnight Obsidian + Electric Cyan
 * design system. Pre-selects [I18n.suggestedLanguage] and persists the user's choice on confirm.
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
                            VeloxColors.Cyan.copy(alpha = 0.12f),
                            VeloxColors.Cyan.copy(alpha = 0.03f),
                            Color.Transparent,
                        ),
                        center = Offset(size.width * 0.16f, size.height * 0.08f),
                        radius = maxOf(size.width, size.height) * 0.62f,
                    ),
                )
                drawRect(
                    brush = Brush.radialGradient(
                        colors = listOf(
                            VeloxColors.Violet.copy(alpha = 0.09f),
                            VeloxColors.HyperBlue.copy(alpha = 0.03f),
                            Color.Transparent,
                        ),
                        center = Offset(size.width * 0.88f, size.height * 0.14f),
                        radius = maxOf(size.width, size.height) * 0.54f,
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
                .padding(horizontal = 24.dp, vertical = 20.dp),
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
                // Brand badge + Velox title
                Surface(
                    shape = RoundedCornerShape(16.dp),
                    color = VeloxColors.GlassCard.copy(alpha = 0.90f),
                    border = BorderStroke(1.dp, GlassCardBorderActiveBrush),
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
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

                Spacer(modifier = Modifier.height(22.dp))

                Text(
                    text = "Scegli la lingua / Choose your language",
                    style = MaterialTheme.typography.headlineMedium.copy(
                        fontSize = 24.sp,
                        lineHeight = 30.sp,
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

                Spacer(modifier = Modifier.height(28.dp))

                Column(
                    modifier = Modifier.fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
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

                Spacer(modifier = Modifier.height(16.dp))
            }

            Spacer(modifier = Modifier.height(12.dp))

            // Primary bottom CTA synced with currently selected language card
            val ctaLabel = if (selectedLang == I18n.Lang.IT) "Continua" else "Continue"
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 56.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(VeloxCtaGradient)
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
    Surface(
        onClick = onClick,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 78.dp)
            .semantics {
                selected = isSelected
                role = Role.RadioButton
            },
        shape = RoundedCornerShape(18.dp),
        color = if (isSelected) VeloxColors.CyanContainer.copy(alpha = 0.85f) else VeloxColors.GlassCard,
        border = if (isSelected) {
            BorderStroke(1.4.dp, GlassCardBorderActiveBrush)
        } else {
            BorderStroke(1.dp, GlassCardBorderBrush)
        },
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 16.dp, vertical = 16.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Surface(
                modifier = Modifier.size(44.dp),
                shape = RoundedCornerShape(12.dp),
                color = if (isSelected) VeloxColors.Cyan.copy(alpha = 0.18f) else VeloxColors.SlateContainer,
                border = BorderStroke(
                    width = 1.dp,
                    color = if (isSelected) VeloxColors.Cyan else VeloxColors.SlateBorder,
                ),
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Text(
                        text = codeBadge,
                        style = MaterialTheme.typography.labelLarge.copy(fontWeight = FontWeight.Bold),
                        color = if (isSelected) VeloxColors.Cyan else VeloxColors.TextSecondary,
                        maxLines = 1,
                    )
                }
            }

            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleMedium.copy(
                        fontWeight = FontWeight.Bold,
                        fontSize = 17.sp,
                    ),
                    color = if (isSelected) VeloxColors.CyanOnContainer else VeloxColors.TextPrimary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (isSelected) {
                        VeloxColors.CyanOnContainer.copy(alpha = 0.80f)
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
                    .background(if (isSelected) VeloxColors.Cyan else Color.Transparent),
                contentAlignment = Alignment.Center,
            ) {
                if (isSelected) {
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
                } else {
                    Canvas(modifier = Modifier.fillMaxSize()) {
                        drawCircle(
                            color = VeloxColors.SlateBorder,
                            style = Stroke(width = 1.5.dp.toPx()),
                        )
                    }
                }
            }
        }
    }
}
