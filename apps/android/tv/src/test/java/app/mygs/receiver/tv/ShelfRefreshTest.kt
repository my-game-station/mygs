package app.mygs.receiver.tv

import kotlinx.coroutines.runBlocking
import org.junit.Assert.*
import org.junit.Test

class ShelfRefreshTest {
 @Test fun shouldersReachThePanelButOnlyHomeSwitchesTabs(){
  val home=Route.Home(Tab.LIBRARY)
  assertSame(home,shoulderHome(home,false))
  assertNull(shoulderHome(home,true))
  assertNull(shoulderHome(Route.Device("a"),false))
 }

 /** LB and RB on a seat move the player, on the Shelf too, where the top page is Home. */
 @Test fun aSeatHoldsTheShouldersWhileItHasFocus(){
  assertEquals(1,seatHeld(null,1,true))
  // Focus moves on to seat 2: whichever of the two is told first.
  assertEquals(2,seatHeld(seatHeld(1,1,false),2,true));assertEquals(2,seatHeld(seatHeld(1,2,true),1,false))
  assertNull(seatHeld(2,2,false))
  val root=java.io.File("src/main/java/app/mygs/receiver/tv/TvApp.kt").readText()
  assertTrue("the root leaves them to the seat","shoulderHome(nav.top,nav.overlayOpen||nav.layer!=null||nav.seat!=null)" in root)
 }

 @Test fun detailsFoldWhenTheirGameIsRemoved(){
  assertTrue(shelfGameLeft(ShelfZone.DETAILS,"a",listOf("b")))
  assertFalse(shelfGameLeft(ShelfZone.DETAILS,"a",listOf("b","a")))
  assertFalse(shelfGameLeft(ShelfZone.COVER,"a",listOf("b")))
 }

 @Test fun emptyFocusWaitsForPlacementAndTheOverlay(){
  assertTrue(emptyOwnsFocus(true,true,false,false))
  assertFalse(emptyOwnsFocus(false,true,false,false))
  assertFalse(emptyOwnsFocus(true,false,false,false))
  assertFalse(emptyOwnsFocus(true,true,true,false))
  assertFalse(emptyOwnsFocus(true,true,false,true))
 }

 @Test fun headerComposesBeforeEntryAndLeavesAfterExit()=runBlocking{
  val events=mutableListOf<String>()
  stageGamesHeader(true,false,{events+="frame"},{events+="header $it"}){events+="shift"}
  assertEquals(listOf("header true","frame","frame","shift"),events)
  events.clear()
  stageGamesHeader(false,true,{events+="frame"},{events+="header $it"}){events+="shift"}
  assertEquals(listOf("shift","frame","frame","header false"),events)
 }

 @Test fun aCoverMovePreparesOnlyTheIncomingHead(){
  assertEquals("b",shelfWarmKey(true,true,ShelfZone.COVER,"b","a"))
  assertNull(shelfWarmKey(true,true,ShelfZone.COVER,"b","b"))
 }

 @Test fun appsPreparesTheHeadItWillShowOnEntry(){
  assertEquals("a",shelfWarmKey(true,false,ShelfZone.COVER,"b","a"))
  assertNull(shelfWarmKey(false,false,ShelfZone.COVER,"b","a"))
  assertNull(shelfWarmKey(true,true,ShelfZone.DETAILS,"b","a"))
 }

 @Test fun warmHeadStaggersTheThreePartsAheadOfPromotion()=runBlocking{
  val events=mutableListOf<String>()
  stageShelfHead({events+="frame"}){events+=it.name}
  assertEquals(listOf("frame","TITLE","frame","TAGS","frame","BUTTONS"),events)
 }
}
