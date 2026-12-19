package com.bleprox.beacon.ui.theme

import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp

/**
 * Material 3 theme tuned to look native on Samsung OneUI (7 / 8 / 9).
 *
 * A fixed dark scheme rather than a light/dark switch: this is a single utility
 * screen whose diagnostics block stays readable on a dark background, and
 * pinning the scheme keeps the look identical across OneUI versions. The
 * surfaces use OneUI's near-black greys and the accent is Samsung's blue.
 */
@Composable
fun BeaconTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = BeaconColorScheme,
        shapes = BeaconShapes,
        content = content,
    )
}

// ------------------------------------------------------------------ palette --

/** OneUI Dark screen background. */
private val OneUiBackground = Color(0xFF0A0A0C)

/** OneUI card / elevated surface. */
private val OneUiSurface = Color(0xFF17171B)

/** OneUI secondary container, used for inset blocks. */
private val OneUiSurfaceVariant = Color(0xFF1E1E24)

private val OneUiOnSurface = Color(0xFFF3F3F6)
private val OneUiOnSurfaceVariant = Color(0xFFA0A0AB)
private val OneUiOutline = Color(0xFF3A3A44)
private val OneUiOutlineVariant = Color(0xFF26262D)

/** Samsung blue accent. */
private val OneUiPrimary = Color(0xFF3E91FF)
private val OneUiOnPrimary = Color(0xFF001A33)

/** Soft blue fill for the active master-switch plinth. */
private val OneUiPrimaryContainer = Color(0xFF12305A)
private val OneUiOnPrimaryContainer = Color(0xFFD6E4FF)

private val BeaconColorScheme = darkColorScheme(
    primary = OneUiPrimary,
    onPrimary = OneUiOnPrimary,
    primaryContainer = OneUiPrimaryContainer,
    onPrimaryContainer = OneUiOnPrimaryContainer,
    secondary = OneUiPrimary,
    onSecondary = OneUiOnPrimary,
    secondaryContainer = OneUiPrimaryContainer,
    onSecondaryContainer = OneUiOnPrimaryContainer,
    tertiary = OneUiPrimary,
    onTertiary = OneUiOnPrimary,
    background = OneUiBackground,
    onBackground = OneUiOnSurface,
    surface = OneUiSurface,
    onSurface = OneUiOnSurface,
    surfaceVariant = OneUiSurfaceVariant,
    onSurfaceVariant = OneUiOnSurfaceVariant,
    outline = OneUiOutline,
    outlineVariant = OneUiOutlineVariant,
    error = Color(0xFFFF6B6B),
    onError = Color(0xFF3A0A0A),
    errorContainer = Color(0xFF3A1414),
    onErrorContainer = Color(0xFFFFDAD6),
    scrim = Color(0xFF000000),
)

// ------------------------------------------------------------------- shapes --

/** OneUI's generous card rounding, so `Card` picks up 24 dp by default. */
private val BeaconShapes = Shapes(
    extraSmall = RoundedCornerShape(8.dp),
    small = RoundedCornerShape(12.dp),
    medium = RoundedCornerShape(24.dp),
    large = RoundedCornerShape(26.dp),
    extraLarge = RoundedCornerShape(28.dp),
)
