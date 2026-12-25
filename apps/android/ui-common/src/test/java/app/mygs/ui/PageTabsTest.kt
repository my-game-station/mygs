package app.mygs.ui

import org.junit.Assert.assertEquals
import org.junit.Test
import app.mygs.core.library.*
import app.mygs.core.panel.*
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.ui.*

class PageTabsTest {
    @Test
    fun gamePanelTabsComeFromVisibleSectionsAndFixedChrome() {
        val body = """{"source":{"kind":"extension","id":"astroport","name":"Astroport"},"sections":[
          {"id":"empty-display","surface":"panel","tab":"display","items":[]},
          {"id":"source-one","surface":"panel","tab":"source","items":[
            {"id":"info","kind":"info","label":"Info"}
          ]},
          {"id":"upkeep","surface":"panel","tab":"maintenance","items":[
            {"id":"build","kind":"button","label":"Build"}
          ]},
          {"id":"source-two","surface":"panel","tab":"source","items":[
            {"id":"switch","kind":"switch","label":"Switch","value":false}
          ]},
          {"id":"hidden-source","surface":"panel","tab":"source","items":[
            {"id":"detail","kind":"info","label":"Detail","visible_if":{"key":"switch","equals":true}}
          ]}
        ]}"""
        val page = parsePage(body)
        val tabs = pageTabs(page)
        assertEquals(listOf("maintenance", "advanced", "about", "source"), tabs.map { it.id })
        assertEquals("Astroport", tabs.last().label)
        assertEquals(listOf("upkeep"), tabs.first().sections.map { it.id })
        assertEquals(listOf("source-one", "source-two"), tabs.last().sections.map { it.id })
        assertEquals(listOf("maintenance", "advanced", "about"), pageTabs(page.copy(sections = emptyList())).map { it.id })
        assertEquals("maintenance", activePageTab(pageTabs(null), "source").id)
        assertEquals("display", pageTabs(parsePage(body.replace("[]", """[{"id":"mode","kind":"info","label":"Mode"}]"""))).first().id)
    }
    @Test
    fun aGameWithModsGetsAModsTabAfterDisplay() {
        val page = parsePage("""{"sections":[
          {"id":"look","surface":"panel","tab":"display","items":[{"id":"mode","kind":"info","label":"Mode"}]},
          {"id":"mygs.mods","surface":"panel","tab":"mods","items":[
            {"id":"mygs.mods","kind":"toggle_list","label":"Mods","orderable":true,"entries":[{"id":"a","label":"A"}],"value":["a"]}
          ]}
        ]}""")
        assertEquals(listOf("display", "mods", "maintenance", "advanced", "about"), pageTabs(page).map { it.id })
        assertEquals("Mods", pageTabs(page)[1].label)
        assertEquals(listOf("display", "maintenance", "advanced", "about"), pageTabs(page.copy(sections = page.sections.take(1))).map { it.id })
    }
    @Test
    fun shoulderButtonsStepThroughTabsAndWrap() {
        val tabs = pageTabs(null)
        assertEquals("advanced", stepTab(tabs, tabs.first(), 1).id)
        assertEquals("about", stepTab(tabs, tabs.first(), -1).id)
        assertEquals("maintenance", stepTab(tabs, tabs.last(), 1).id)
        assertEquals(tabs.first(), stepTab(tabs.take(1), tabs.first(), 1))
    }
}
