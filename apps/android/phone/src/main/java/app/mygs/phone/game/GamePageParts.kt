package app.mygs.phone.game

import app.mygs.core.panel.Page
import app.mygs.core.panel.PageItem
import app.mygs.core.panel.PageSection
import app.mygs.core.panel.sectionsFor
import app.mygs.ui.pageTabs

data class GamePageParts(
    val hero: Pair<PageSection, PageItem>?,
    val banners: List<PageSection>,
    val about: List<PageSection>,
    val menu: List<PageSection>,
)

fun gamePageParts(page: Page?): GamePageParts {
    val hero = page?.sectionsFor("hero").orEmpty().firstNotNullOfOrNull { section ->
        section.items.firstOrNull { it.kind == "button" }?.let { item ->
            section to item.copy(icon = item.icon ?: section.icon)
        }
    }
    return GamePageParts(
        hero = hero,
        banners = page?.sectionsFor("banner").orEmpty(),
        about = pageTabs(page).first { it.id == "about" }.sections,
        menu = page?.sectionsFor("menu").orEmpty().filter { section ->
            section.items.any { it.kind == "button" }
        },
    )
}
