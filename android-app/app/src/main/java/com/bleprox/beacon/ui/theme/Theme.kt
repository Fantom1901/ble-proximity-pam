package com.bleprox.beacon.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable

/**
 * Material 3 theme for the beacon app.
 *
 * A fixed dark scheme rather than a light/dark switch: this is a single
 * utility screen whose diagnostics block stays readable on a dark background,
 * and pinning the scheme keeps the look identical across OneUI versions.
 */
@Composable
fun BeaconTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = BeaconColorScheme,
        content = content,
    )
}

private val BeaconColorScheme = darkColorScheme()
