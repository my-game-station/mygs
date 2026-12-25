package app.mygs.ui

import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.mygs.core.panel.GamePanelData
import app.mygs.core.panel.Page
import app.mygs.core.panel.PageItem
import app.mygs.core.panel.PageSection
import app.mygs.core.panel.PageTarget
import app.mygs.core.panel.isPairedPageValue
import app.mygs.core.panel.sectionsFor

data class PageTab(val id: String, val label: String, val icon: Int, val sections: List<PageSection>)

fun pageTabs(page: Page?): List<PageTab> {
    val panels = page?.sectionsFor("panel").orEmpty().groupBy { it.tab }
    fun tab(id: String, label: String, icon: Int) = PageTab(id, label, icon, panels[id].orEmpty())
    return listOfNotNull(
        tab("display", "Display", R.drawable.ic_monitor).takeIf { it.sections.isNotEmpty() },
        tab("mods", "Mods", R.drawable.ic_sparkles).takeIf { it.sections.isNotEmpty() },
        tab("maintenance", "Maintenance", R.drawable.ic_wrench),
        tab("advanced", "Advanced", R.drawable.ic_sliders_horizontal),
        tab("about", "About", R.drawable.ic_info),
        tab("source", page?.source?.name ?: "Source", R.drawable.ic_package).takeIf { it.sections.isNotEmpty() },
    )
}

fun activePageTab(tabs: List<PageTab>, id: String?): PageTab =
    tabs.firstOrNull { it.id == id } ?: tabs.first()

fun PageItem.lockedForPage(reason: String?): PageItem =
    if (reason != null && disabledReason == null && (isPairedPageValue() || kind == "button")) {
        copy(disabledReason = reason)
    } else this

@Composable
fun GamePageSection(
    section: PageSection, page: Page, target: PageTarget, data: GamePanelData,
    lock: String?, running: Boolean, launch: (String) -> Unit,
) {
    Column(Modifier.focusGroup(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        PageSectionHeading(section)
        section.items.forEach { item ->
            key(item.id) {
                val reason = lock ?: "Not while the game is running".takeIf {
                    running && (item.isPairedPageValue() || item.raw.optBoolean("launch"))
                }
                PageItemRow(item.lockedForPage(reason), page,
                    onValue = { data.edit(target, section.id, item.id, it) },
                    onPress = { data.press(target, section.id, item.id, launch) })
            }
        }
    }
}
