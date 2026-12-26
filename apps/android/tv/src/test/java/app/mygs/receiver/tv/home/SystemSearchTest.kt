package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SystemSearchTest {
 private val apps=listOf(HomeApp("a","SmartTube"),HomeApp("b","Jellyfin"),HomeApp("c","YouTube"))
 private val games=listOf("t1" to "Tomb Raider","t2" to "Rise of the Tomb Raider","p" to "Portal 2")
 private val settings=listOf(SettingHit("picture","Picture","picture:resolution","Resolution"),SettingHit("home","Home","home:start_on","Start on"))

 @Test fun emptyQueryFindsNothing(){
  val r=searchAll("  ",apps,games,settings)
  assertTrue(r.apps.isEmpty()&&r.games.isEmpty()&&r.settings.isEmpty())
 }

 @Test fun wordStartsComeBeforeMatchesInsideAWord(){
  // Both only match inside a word: they keep the order they came in.
  assertEquals(listOf("a","c"),searchAll("tube",apps,games,settings).apps.map{it.pkg})
  assertEquals(listOf("c"),searchAll("you",apps,games,settings).apps.map{it.pkg})
  assertEquals(listOf("t1","t2"),searchAll("tomb",apps,games,settings).games)
 }

 @Test fun findsAcrossAppsGamesAndSettings(){
  val r=searchAll("res",apps,games,settings)
  assertEquals(listOf("picture:resolution"),r.settings.map{it.key})
  assertEquals(emptyList<String>(),r.games)
 }

 @Test fun caseIsIgnored(){
  assertEquals(listOf("b"),searchAll("JELLY",apps,games,settings).apps.map{it.pkg})
 }
 @Test fun aRowToolNarrowsTheSearchToItsKind(){
  val r=searchAll("t",apps,games,settings+SettingHit("x","X","x:t","Theme"))
  assertTrue(r.apps.isNotEmpty()&&r.games.isNotEmpty()&&r.settings.isNotEmpty())
  r.within(SearchScope.APPS).let{assertEquals(r.apps,it.apps);assertTrue(it.games.isEmpty()&&it.settings.isEmpty())}
  r.within(SearchScope.GAMES).let{assertEquals(r.games,it.games);assertTrue(it.apps.isEmpty()&&it.settings.isEmpty())}
  assertEquals(r,r.within(SearchScope.ALL))
  assertEquals("Search apps",searchHint(SearchScope.APPS))
  assertEquals("Search games",searchHint(SearchScope.GAMES))
  assertEquals("Apps, games and settings",searchHint(SearchScope.ALL,home=true))
  assertEquals("Games and settings",searchHint(SearchScope.ALL,home=false))
 }
 @Test fun upAndDownSkipEmptySections(){
  val onlyGamesAndSettings=searchAll("res",apps,games,settings+SettingHit("x","X","x:r","Resume")).let{it.copy(games=listOf("t1"))}
  assertEquals(SearchStop.GAMES,nextStop(SearchStop.FIELD,1,onlyGamesAndSettings))
  assertEquals(SearchStop.GAMES,nextStop(SearchStop.SETTINGS,-1,onlyGamesAndSettings))
  assertEquals(SearchStop.FIELD,nextStop(SearchStop.GAMES,-1,onlyGamesAndSettings))
  assertEquals(null,nextStop(SearchStop.SETTINGS,1,onlyGamesAndSettings))
  assertEquals(null,nextStop(SearchStop.FIELD,-1,onlyGamesAndSettings))
  val none=SearchResults(emptyList(),emptyList(),emptyList())
  assertEquals(null,nextStop(SearchStop.FIELD,1,none))
 }
 @Test fun aCoverNameIsCentredUnderItAndKeptOnScreen(){
  // Centred where there is room.
  assertEquals(300,nameLeft(400,200,96,1824))
  // Near the left edge it starts at the margin, never cut off; at the right it ends at the margin.
  assertEquals(96,nameLeft(72,200,96,1824))
  assertEquals(1624,nameLeft(1800,200,96,1824))
 }

 @Test fun reduceMotionUsesTheDestinationThroughoutTheFade(){
  val opener=androidx.compose.ui.geometry.Rect(10f,20f,110f,60f)
  assertEquals(opener,searchOpener(opener,false))
  assertEquals(null,searchOpener(opener,true))
 }
}
