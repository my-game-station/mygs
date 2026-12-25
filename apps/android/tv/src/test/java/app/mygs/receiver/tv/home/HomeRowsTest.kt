package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HomeRowsTest {
 @Test fun noInputsSkipsTheRow(){
  val rows=homeRows(0,true)
  assertEquals(listOf(HomeRow.APPS,HomeRow.GAMES),rows)
  assertNull(rowAbove(HomeRow.APPS,rows))
 }

 @Test fun inputsOff(){
  assertEquals(listOf(HomeRow.APPS,HomeRow.GAMES),homeRows(3,false))
 }

 @Test fun order(){
  val rows=homeRows(3,true)
  assertEquals(listOf(HomeRow.INPUTS,HomeRow.APPS,HomeRow.GAMES),rows)
  assertEquals(HomeRow.APPS,rowAbove(HomeRow.GAMES,rows))
  assertEquals(HomeRow.INPUTS,rowAbove(HomeRow.APPS,rows))
  assertNull(rowAbove(HomeRow.INPUTS,rows))
 }

 @Test fun unknownInputsKeepTheirPlace(){
  assertEquals(listOf(HomeRow.INPUTS,HomeRow.APPS,HomeRow.GAMES),homeRows(null,true))
  assertEquals(listOf(HomeRow.APPS,HomeRow.GAMES),homeRows(null,false))
 }

 @Test fun startOn(){
  assertEquals(HomeRow.GAMES,startRow("games"))
  assertEquals(HomeRow.APPS,startRow("apps"))
  assertEquals(HomeRow.APPS,startRow("x"))
 }

 @Test fun allHiddenShowsUnhide(){
  assertEquals(listOf(AppTile.Unhide),appTiles(emptyList()))
  assertEquals(listOf(AppTile.App(HomeApp("a","A"))),appTiles(listOf(HomeApp("a","A"))))
 }
 @Test fun backGoesToTheRowStartThenToApps(){
  assertEquals(HomeBack.FIRST,homeBack(HomeRow.APPS,4))
  assertEquals(HomeBack.STAY,homeBack(HomeRow.APPS,0))
  assertEquals(HomeBack.FIRST,homeBack(HomeRow.GAMES,3))
  assertEquals(HomeBack.APPS,homeBack(HomeRow.GAMES,0))
  assertEquals(HomeBack.FIRST,homeBack(HomeRow.INPUTS,2))
  assertEquals(HomeBack.APPS,homeBack(HomeRow.INPUTS,0))
 }
 private val tops=mapOf(HomeRow.APPS to (0f to 180f),HomeRow.INPUTS to (208f to 130f),HomeRow.GAMES to (366f to 482f))

 @Test fun gamesPutsTheShelfAtTheTop(){
  // The Games row's content (the Shelf) sits 22 under its top: its title rises out of sight.
  assertEquals(-388f,homeShift(HomeRow.GAMES,tops,460f,22f)!!,0.01f)
 }

 @Test fun anotherRowArrivingDoesNotMoveApps(){
  assertEquals(140f,homeShift(HomeRow.APPS,tops,460f,22f)!!,0.01f)
  assertEquals(140f,homeShift(HomeRow.APPS,tops.filterKeys{it==HomeRow.APPS},460f,22f)!!,0.01f)
 }

 @Test fun inputsCentre(){
  assertEquals(230f-208f-65f,homeShift(HomeRow.INPUTS,tops,460f,22f)!!,0.01f)
 }

 @Test fun unmeasuredRowsHoldThePage(){
  assertNull(homeShift(HomeRow.APPS,emptyMap(),460f,0f))
 }

 @Test fun aRowIsEnteredOnItsLastTileElseItsFirst(){
  assertEquals("app:b",rowEntry("app:b",listOf("app:a","app:b")))
  // The last one was hidden or uninstalled since.
  assertEquals("app:a",rowEntry("app:gone",listOf("app:a","app:b")))
  assertEquals("app:a",rowEntry(null,listOf("app:a")))
  assertNull(rowEntry(null,emptyList()))
 }
 @Test fun restingNamesAreDimAndHandOverToTheBrightOne(){
  assertEquals(LABEL_REST,restLabelAlpha(0f,0f),1e-6f)
  assertEquals(0f,restLabelAlpha(1f,0f),1e-6f)
  // A row without focus dims its names further; out-of-range progress is held.
  assertEquals(LABEL_REST*0.5f,restLabelAlpha(0f,0.5f),1e-6f)
  assertEquals(LABEL_REST,restLabelAlpha(-1f,0f),1e-6f)
  assertEquals(1f,labelScale(0f),1e-6f)
  assertEquals(LABEL_SCALE,labelScale(1f),1e-6f)
  assertEquals(LABEL_SCALE,labelScale(2f),1e-6f)
 }
 @Test fun aRowFadesOutAsItSlidesUnderTheBar(){
  assertEquals(1f,underBarAlpha(0f,200f),1e-6f)
  assertEquals(1f,underBarAlpha(150f,200f),1e-6f)
  assertEquals(0.5f,underBarAlpha(-200f*UNDER_BAR_FADE/2,200f),1e-6f)
  assertEquals(0f,underBarAlpha(-200f*UNDER_BAR_FADE,200f),1e-6f)
  assertEquals(0f,underBarAlpha(-500f,200f),1e-6f)
  // Not measured yet: whole.
  assertEquals(1f,underBarAlpha(-50f,0f),1e-6f)
 }
 @Test fun inputGlassRunsFromRestToLiftedAndStopsAtTheEnds(){
  assertEquals(INPUT_GLASS,glassAt(0f));assertEquals(INPUT_GLASS_LIT,glassAt(1f))
  assertEquals(INPUT_GLASS,glassAt(-1f));assertEquals(INPUT_GLASS_LIT,glassAt(2f))
  assertEquals((INPUT_GLASS.alpha+INPUT_GLASS_LIT.alpha)/2,glassAt(0.5f).alpha,0.01f)
 }
 /** An input's name: dim at rest like the apps' names, whole once its tile has lifted. */
 @Test fun inputNameIsDimAtRestAndBrightLifted(){
  assertEquals(LABEL_REST,inputLabelAlpha(0f),1e-6f)
  assertEquals(1f,inputLabelAlpha(1f),1e-6f)
  assertEquals(1f,inputLabelAlpha(2f),1e-6f)
  assertTrue(inputLabelAlpha(0.5f)>LABEL_REST)
 }

 @Test fun aLiftedOrMovingBannerStaysAboveRestingTiles(){
  assertEquals(0f,bannerZ(0f,false))
  assertEquals(1f,bannerZ(0.01f,false))
  assertEquals(1f,bannerZ(1f,false))
  assertEquals(1f,bannerZ(0f,true))
 }
}
