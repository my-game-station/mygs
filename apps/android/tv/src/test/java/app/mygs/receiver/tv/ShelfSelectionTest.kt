package app.mygs.receiver.tv

import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.stream.Phase
import app.mygs.core.stream.QuestionChoice
import org.junit.Assert.assertEquals
import org.junit.Test

class ShelfSelectionTest {
 private val keys=listOf("a","b","c","d","e","f","g","h")

 @Test fun selectionFollowsKeyAcrossRefresh(){
  // "d" was at 3; a poll put three games before it.
  val after=listOf("x","y","z","a","b","c","e","d")
  assertEquals(3,shelfSelection(keys,"d",0))
  assertEquals(7,shelfSelection(after,"d",3))
 }

 @Test fun removedKeyKeepsIndexClamped()=assertEquals(4,shelfSelection(listOf("a","b","c","d","e"),"gone",9))

 @Test fun removedKeyKeepsItsPlace()=assertEquals(2,shelfSelection(keys,"gone",2))

 // Search opens the Library from the bar: the cover took focus from its field, which closed at once.
 @Test fun coverLeavesFocusOnTheBar(){
  assertEquals(false,coverTakesFocus(ShelfZone.COVER,onBar=leftOnBar(inTabs=true,lastMoveAt=5),held=false))
  // At start the window puts focus on the bar by itself, and a page opened from elsewhere starts on its cover.
  assertEquals(true,coverTakesFocus(ShelfZone.COVER,onBar=leftOnBar(inTabs=true,lastMoveAt=0),held=false))
  assertEquals(true,coverTakesFocus(ShelfZone.COVER,onBar=leftOnBar(inTabs=false,lastMoveAt=5),held=false))
  assertEquals(false,coverTakesFocus(ShelfZone.COVER,onBar=false,held=true))
  assertEquals(false,coverTakesFocus(ShelfZone.DETAILS,onBar=false,held=false))
 }

 @Test fun emptyIsZero(){
  assertEquals(0,shelfSelection(emptyList(),"a",5))
  assertEquals(0,shelfSelection(keys,null,-3))
 }

 // The details follow focus 220 ms late: A acts on the cover that has focus, never on the game they still show.
 @Test fun aOnCoverActsOnFocusedGame(){
  // A on "c" while the details still hold "b": wait, never run "b".
  assertEquals(MainRun.WAIT,mainFor(runFor="c",bodyKey="b",shownKey="b"))
  // The body key moved to "c" but its state still belongs to "b" for a frame: still wait.
  assertEquals(MainRun.WAIT,mainFor(runFor="c",bodyKey="c",shownKey="b"))
  assertEquals(MainRun.RUN,mainFor(runFor="c",bodyKey="c",shownKey="c"))
  assertEquals(MainRun.SKIP,mainFor(runFor=null,bodyKey="c",shownKey="c"))
 }
 // Back from a game whose cover a filter hides: the Shelf on its first cover, not the game page, not a crash.
 @Test fun endedGameNotShownSelectsFirst(){
  val nav=TvNav().apply{shelfKey="b";focus["shelf"]="more"}
  nav.landAfterGame("gone",shelfKeys=listOf("a","b"))
  assertEquals(listOf<Route>(Route.Home(Tab.LIBRARY)),nav.stack)
  assertEquals(0,shelfSelection(listOf("a","b"),nav.shelfKey,previousIndex=1))
  // The cover takes focus, not a button saved before the game.
  assertEquals(null,nav.focus["shelf"])
 }

 @Test fun shelfLandingSelectsThePlayedGameWithItsButtonsFocused(){
  val nav=TvNav().apply{home(Tab.SETTINGS);shelfKey="a"}
  nav.landAfterGame("c",shelfKeys=listOf("a","b","c"))
  assertEquals(listOf<Route>(Route.Home(Tab.LIBRARY)),nav.stack)
  assertEquals("c",nav.shelfKey)
  // The Shelf focuses the game's own first button once composed, not a fixed one it may not draw.
  assertEquals(SHELF_LANDING,nav.focus["shelf"])
 }

 @Test fun gridLandingOpensTheGamePage(){
  val nav=TvNav()
  nav.landAfterGame("c",shelfKeys=null)
  assertEquals(listOf(Route.Home(Tab.LIBRARY),Route.Game("c")),nav.stack)
  assertEquals(null,nav.shelfKey)
 }

 @Test fun emptyShelfLandingStaysOnTheShelf(){
  val nav=TvNav()
  nav.landAfterGame("gone",shelfKeys=emptyList())
  assertEquals(listOf<Route>(Route.Home(Tab.LIBRARY)),nav.stack)
  assertEquals(null,nav.shelfKey)
 }

 // The Shelf stood on another game: leaving that one keeps the ended game's question.
 @Test fun onlyTheEndedGamesPageClearsIt(){
  val game=Game("h","1","Castle","c",true,true,false,"steam",false);val ended=Phase.Ended(Title("c","Castle",listOf(game)),game,null)
  assertEquals(true,endedOn(ended,"c"))
  assertEquals(false,endedOn(ended,"a"))
  assertEquals(false,endedOn(Phase.Idle,"c"))
 }

 // The answers' own line stood on two cards; the window says it once, after the question's lines.
 @Test fun theQuestionSaysOnceThatTheOtherSideIsBackedUp(){
  val backed="The other side is backed up first"
  val choices=listOf(QuestionChoice("cloud-use-remote","↓","Use Cloud",backed),QuestionChoice("cloud-use-local","↑","Use Cedar",backed),QuestionChoice("cloud-local","▶","Play without Cloud"))
  assertEquals(listOf("Cloud: 1 MB","Cedar: 2 MB",backed),questionLines(listOf("Cloud: 1 MB","Cedar: 2 MB"),choices))
  assertEquals(emptyList<String>(),questionLines(emptyList(),choices.takeLast(1)))
 }
}
