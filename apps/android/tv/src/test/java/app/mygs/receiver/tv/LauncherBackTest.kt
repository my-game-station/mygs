package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertTrue
import org.junit.Test

class LauncherBackTest {
 @Test fun homeNeverExits() {
  val nav=TvNav(home=true)
  assertTrue(nav.back())
  assertEquals(listOf<Route>(Route.Home(Tab.LIBRARY)),nav.stack)
 }

 /** MyGS TV is the games alone: it opens on them, stays on them, and B there leaves the app. */
 @Test fun mygsTvIsTheGamesAndBackLeavesIt() {
  val nav=TvNav(home=false)
  assertEquals(HomeRow.GAMES,nav.homeRow)
  nav.home(Tab.DEVICES);assertTrue(nav.back());assertEquals(HomeRow.GAMES,nav.homeRow)
  assertFalse(nav.back())
 }
 /** A on the Library tab while it shows goes to the selected cover: there is no app to go to. */
 @Test fun mygsTvsLibraryTabFocusesTheCover() {
  val nav=TvNav(home=false);var asked=0
  nav.focusShelf={asked++;true}
  nav.focusHomeApp()
  assertEquals(1,asked);assertEquals(HomeRow.GAMES,nav.homeRow)
 }
 @Test fun upFromTheGamesIsTheAppsRow() {
  val nav=TvNav(home=true);nav.homeRow=HomeRow.GAMES;nav.aboveGames()
  assertEquals(HomeRow.APPS,nav.homeRow)
 }

 @Test fun anotherTabStillReturnsHome() {
  val nav=TvNav(home=true);nav.home(Tab.DOWNLOADS)
  assertTrue(nav.back())
  assertEquals(Route.Home(Tab.LIBRARY),nav.top)
 }
 @Test fun homeKeyReturnsToStart() {
  val nav=TvNav(home=true);nav.home(Tab.DEVICES);nav.go(Route.Device("h"));nav.homeRow=HomeRow.GAMES
  nav.goHome(HomeRow.APPS)
  assertEquals(listOf<Route>(Route.Home(Tab.LIBRARY)),nav.stack)
  assertEquals(HomeRow.APPS,nav.homeRow)
 }

 @Test fun downLeavesAppsOnlyWhenNothingMovesAndTheToolsAreShut() {
  assertTrue(appsDownToGames(moving=null,tools=false))
  assertFalse(appsDownToGames(moving="a.b",tools=false))
  assertFalse(appsDownToGames(moving=null,tools=true))
 }

 @Test fun afterAGameHomeComesBackOnTheGamesRow() {
  val nav=TvNav(home=true);nav.homeRow=HomeRow.APPS
  nav.landAfterGame("k",listOf("j","k"))
  assertEquals(HomeRow.GAMES,nav.homeRow)
  assertEquals("k",nav.shelfKey)
 }

 // The search closing gave focus back to the old cover, which wrote itself over the game just chosen.
 @Test fun theGameChosenInTheSearchOutlastsTheOldCoversFocus() {
  val nav=TvNav(home=true);nav.home(Tab.SETTINGS);nav.shelfKey="old"
  nav.pickGame("chosen")
  assertEquals(listOf<Route>(Route.Home(Tab.LIBRARY)),nav.stack)
  assertEquals(HomeRow.GAMES,nav.homeRow)
  assertEquals("chosen",nav.shelfKey)
  nav.shelfKey="old"
  assertEquals("chosen",nav.shelfPick?.key)
  val first=nav.shelfPick
  nav.pickGame("chosen")
  assertNotSame(first,nav.shelfPick)
 }

 @Test fun homeKeyForgetsTheRowsMemory() {
  val nav=TvNav(home=true);val mem=nav.homeMemory
  mem.at[0]=2;mem.at[1]=5;mem.last="app:a";mem.lastApp="app:a";mem.lastInput="input:1"
  nav.goHome(HomeRow.APPS)
  assertEquals(0,mem.at[0]);assertEquals(0,mem.at[1])
  assertEquals(null,mem.last);assertEquals(null,mem.lastApp);assertEquals(null,mem.lastInput)
 }

 @Test fun homeKeyOnGamesKeepsTheRowsMemory() {
  val nav=TvNav(home=true);nav.homeMemory.lastApp="app:a"
  nav.goHome(HomeRow.GAMES)
  assertEquals("app:a",nav.homeMemory.lastApp)
 }
}
