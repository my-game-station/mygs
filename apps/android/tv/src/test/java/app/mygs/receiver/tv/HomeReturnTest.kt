package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import app.mygs.receiver.BuildConfig

class HomeReturnTest {
 @Test fun anInputGivesWayToTheLastApp() {
  assertEquals("app:a",awayFromInput("input:hdmi1","app:a"))
  assertNull(awayFromInput("input:hdmi1",null))
  assertEquals("app:b",awayFromInput("app:b","app:a"))
  assertNull(awayFromInput(null,"app:a"))
 }

 /** Up from Inputs to the bar, A on Devices, then Back: Home comes back on the Apps row's last app, not on HDMI 1. */
 @Test fun backFromATabNeverLandsOnAnInput() {
  for(tab in listOf(Tab.DEVICES,Tab.CONTROLLERS,Tab.DOWNLOADS,Tab.SETTINGS)){
   val nav=TvNav();val mem=nav.homeMemory
   nav.homeRow=HomeRow.INPUTS;nav.focus[HOME_SCREEN]="input:hdmi1";mem.last="input:hdmi1";mem.lastApp="app:a";mem.lastInput="input:hdmi1"
   nav.home(tab,launcher=true)
   nav.back(launcher=true)
   assertEquals(Route.Home(Tab.LIBRARY),nav.top)
   assertEquals("app:a",nav.focus[HOME_SCREEN]);assertEquals("app:a",mem.last)
   assertEquals(HomeRow.APPS,nav.homeRow)
   // Inputs keeps its own memory for Up from Apps.
   assertEquals("input:hdmi1",mem.lastInput)
  }
 }

 @Test fun theBarsHomeTabDoesTheSame() {
  val nav=TvNav();nav.home(Tab.DOWNLOADS,launcher=true)
  nav.focus[HOME_SCREEN]="input:av";nav.homeMemory.last="input:av"
  nav.home(Tab.LIBRARY,launcher=true)
  // No app remembered yet: Home's first app takes focus.
  assertNull(nav.focus[HOME_SCREEN]);assertNull(nav.homeMemory.last)
 }

 @Test fun anAppOrTheGamesRowIsKept() {
  val nav=TvNav();nav.homeRow=HomeRow.GAMES;nav.focus[HOME_SCREEN]="app:b"
  nav.home(Tab.DEVICES,launcher=true);nav.back(launcher=true)
  assertEquals("app:b",nav.focus[HOME_SCREEN]);assertEquals(HomeRow.GAMES,nav.homeRow)
 }

 /** The bar's Home tab pressed on Home: the remembered app, else the first app (none saved), never the input below the bar. */
 @Test fun theHomeTabOnHomeFocusesTheRememberedApp() {
  val nav=TvNav();val mem=nav.homeMemory
  nav.homeRow=HomeRow.INPUTS;nav.focus[HOME_SCREEN]="input:hdmi1";mem.last="input:hdmi1";mem.lastApp="app:a"
  val raised=nav.windowFocus
  nav.focusHomeApp()
  assertEquals("app:a",nav.focus[HOME_SCREEN]);assertEquals("app:a",mem.last)
  assertEquals(HomeRow.APPS,nav.homeRow);assertEquals(raised+1,nav.windowFocus)
  mem.lastApp=null;nav.focusHomeApp()
  assertNull(nav.focus[HOME_SCREEN])
 }

 /** Home stays composed under the other pages: leaving it drops its Back hook; a tab's own hook is kept. */
 @Test fun leavingHomeDropsItsBackHook() {
  val nav=TvNav();val home={true}
  nav.onBack=home
  nav.home(Tab.DEVICES,launcher=true)
  assertNull(nav.onBack)
  val devices={true};nav.onBack=devices
  nav.go(Route.Device("h"))
  assertEquals(devices,nav.onBack)
  // Back on Home: Home's remembered item is asked to take focus again.
  nav.back(launcher=true);val raised=nav.windowFocus
  nav.back(launcher=true)
  assertEquals(Route.Home(Tab.LIBRARY),nav.top);assertEquals(raised+1,nav.windowFocus)
  // Back from a game's page too; moving between other pages asks nothing of Home.
  nav.go(Route.Game("g"));val before=nav.windowFocus
  nav.back(launcher=true)
  assertEquals(before+1,nav.windowFocus)
  nav.home(Tab.DEVICES,launcher=true);nav.go(Route.Device("h"));nav.back(launcher=true)
  assertEquals(before+1,nav.windowFocus)
 }

 /** MyGS TV composes the Library again on return: leaving it preserves the Back hook and focus request. */
 @Test fun mygsTvLeavingTheLibraryChangesNothingElse() {
  val nav=TvNav();val library={true}
  nav.onBack=library;val raised=nav.windowFocus
  nav.go(Route.Game("g"),launcher=false)
  assertEquals(library,nav.onBack)
  nav.back(launcher=false)
  assertEquals(Route.Home(Tab.LIBRARY),nav.top);assertEquals(raised,nav.windowFocus)
 }

 @Test fun keptHomeIsPlacedWhileShownOrFading() {
  assert(keptHomePlaced(true,0f));assert(keptHomePlaced(false,0.3f));assert(!keptHomePlaced(false,0f))
 }

 /** Hidden, kept Home stays placed (its layers kept) but far off screen on both axes; shown, at its place. */
 @Test fun hiddenKeptHomeLiesFarOffScreen() {
  assertEquals(0,keptHomeAway(true))
  assert(keptHomeAway(false)>=2)
 }

 @Test fun mygsTvLeavesFocusMemoryAlone() {
  val nav=TvNav();nav.focus[HOME_SCREEN]="input:hdmi1"
  nav.home(Tab.DEVICES,launcher=false);nav.back(launcher=false)
  assertEquals("input:hdmi1",nav.focus[HOME_SCREEN])
 }

 /** A held key's repeats move the page at the short duration, so each newer target is reached before the next. */
 @Test fun heldKeysMoveThePageQuickly() {
  assertEquals(Motion.MICRO,Motion.pageMs(true))
  assertEquals(Motion.DRILL,Motion.pageMs(false))
  assert(Motion.pageMs(true)<Motion.pageMs(false))
 }

 @Test fun theLauncherDecodesItsOneBackdropAtTheScreensWidth() {
  assertEquals(if(BuildConfig.LAUNCHER)1920 else 960,BACKDROP_PX)
 }
}
