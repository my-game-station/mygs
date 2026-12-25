package app.mygs.phone.game

import app.mygs.core.panel.parsePage
import org.junit.Assert.assertEquals
import org.junit.Test

class GamePagePartsTest {
 @Test fun the_game_page_parts_come_from_their_surfaces(){
  val page=parsePage("""{"revision":"p","sections":[
   {"id":"h","surface":"hero","icon":"k","items":[{"id":"build","kind":"button","label":"Build","remote":true}]},
   {"id":"t","surface":"banner","items":[{"id":"trophies","kind":"cards","label":"Trophies","cards":[{"id":"0-1","label":"A"}]}]},
   {"id":"c","surface":"panel","tab":"about","items":[{"id":"content","kind":"rows","label":"Content","rows":[{"id":"x","label":"X","value":"Y"}]}]},
   {"id":"m","surface":"menu","items":[{"id":"launch.cheats","kind":"button","label":"Launch with cheats","remote":true,"launch":true}]}]}""")
  val parts=gamePageParts(page)
  assertEquals("build",parts.hero?.second?.id);assertEquals("k",parts.hero?.second?.icon)
  assertEquals(listOf("t"),parts.banners.map{it.id})
  assertEquals(listOf("c"),parts.about.map{it.id})
  assertEquals(listOf("m"),parts.menu.map{it.id})
  assertEquals(GamePageParts(null,emptyList(),emptyList(),emptyList()),gamePageParts(null))
 }
 // A game on an offline host that can be woken opens on Wake, its main action, not on More.
 @Test fun an_offline_wakeable_host_opens_on_wake() {
  val page=java.io.File("src/main/java/app/mygs/phone/game/GameScreen.kt").readText()
  org.junit.Assert.assertTrue(page.contains("EntryFocus(if(action==MainAction.BACK&&!wake)openers.getValue(PhoneNav.PANEL) else main,key=key)"))
  org.junit.Assert.assertTrue(page.contains("val m=Modifier.focusRequester(main)")&&page.contains("val at=m.then(wide)")&&page.contains("if(wake)PageButton(\"Wake\",at,primary=true)"))
 }
}
