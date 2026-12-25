package app.mygs.phone.game

import app.mygs.core.panel.PlayTab
import app.mygs.core.panel.parsePage
import org.junit.Assert.*
import org.junit.Test

// The rows of More's own tabs are the overlay's (core: PlayRowsTest.more_holds_every_saved_overlay_row_and_nothing_else).
class GameValuesTest {
 private val play=PlayTab.order(phone=true).filter{it!=PlayTab.LEAVE}

 @Test fun more_follows_the_page_without_about_and_ends_on_the_overlays_tabs() {
  assertEquals(listOf("maintenance","advanced","controls","picture","stream","sound","info"),moreTabs(null,play).map{it.id})
  val page=parsePage("""{"revision":"p","source":{"kind":"extension","id":"kytyps5","name":"KytyPS5"},"sections":[
   {"id":"c","surface":"panel","tab":"source","items":[{"id":"cheats","kind":"toggle_list","label":"Cheats","scope":"game","value":[],"entries":[]}]},
   {"id":"a","surface":"panel","tab":"about","items":[{"id":"content","kind":"rows","label":"C","rows":[{"id":"x","label":"X","value":"Y"}]}]}]}""")
  val tabs=moreTabs(page,listOf(PlayTab.PICTURE,PlayTab.STREAM))
  assertEquals(listOf("maintenance","advanced","source","picture","stream"),tabs.map{it.id})
  assertEquals("KytyPS5",tabs.first{it.id=="source"}.label)
  assertEquals(PlayTab.STREAM,tabs.last().play)
  assertEquals("Picture",tabs.first{it.play==PlayTab.PICTURE}.label)
 }
}
