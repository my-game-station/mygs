package app.mygs.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import app.mygs.core.library.GameJob
import app.mygs.core.panel.Page
import app.mygs.core.panel.PageSection

/** Loads assets for the visible sections on this host. Each content key shares one cached image. */
@Composable
fun rememberPageAssets(
    cache: ArtCache,
    hostId: String,
    page: Page,
    sections: List<PageSection>,
    jobs: List<GameJob>,
    post: (() -> Unit) -> Unit,
): PageAssets {
    val source = page.source?.takeIf { it.kind == "extension" }
    val images = mutableMapOf<String, ImageBitmap>()
    if (source != null) {
        val keys = remember(sections) {
            buildSet {
                sections.forEach { section ->
                    section.icon?.let(::add)
                    section.items.forEach { item ->
                        when (item.kind) {
                            "button" -> item.icon?.let(::add)
                        }
                    }
                }
            }
        }
        val px = with(LocalDensity.current) { 52.dp.roundToPx() }
        for (contentKey in keys) {
            key(cache, hostId, source.id, contentKey, px) {
                var image by remember { mutableStateOf(cache.cachedPageIcon(hostId, source.id, contentKey, px)) }
                LaunchedEffect(Unit) {
                    if (image == null) cache.pageIcon(hostId, source.id, contentKey, px, post) { image = it }
                }
                image?.let { images[contentKey] = it }
            }
        }
    }
    // A card asks for its image only when its line is composed.
    val cardPx = with(LocalDensity.current) { 52.dp.roundToPx() }
    val cardIcon = remember<@Composable (String) -> ImageBitmap?>(cache, hostId, source?.id, cardPx, post) { { contentKey ->
        if (source == null) null else key(cache, hostId, source.id, contentKey, cardPx) {
            var image by remember { mutableStateOf(cache.cachedPageIcon(hostId, source.id, contentKey, cardPx)) }
            LaunchedEffect(Unit) {
                if (image == null) cache.pageIcon(hostId, source.id, contentKey, cardPx, post) { image = it }
            }
            image
        }
    } }
    val jobsById = remember(jobs) { jobs.associateBy { it.id } }
    return remember(images, jobsById, cardIcon) { PageAssets(images::get, jobsById::get, cardIcon) }
}
