package app.mygs.receiver.tv

import androidx.compose.ui.focus.FocusRequester
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HomeKeyFocusTest {
 @Test fun home_forgets_the_rows_focus_and_asks_home_to_start_over(){
  val nav=TvNav()
  nav.home(Tab.SETTINGS);nav.focus[HOME_SCREEN]="app:settings";nav.inTabs=true;nav.overlayFrom=FocusRequester()
  val raised=nav.windowFocus
  nav.goHome(HomeRow.APPS)
  assertEquals(Route.Home(Tab.LIBRARY),nav.top)
  assertNull(nav.focus[HOME_SCREEN]);assertFalse(nav.inTabs);assertNull(nav.overlayFrom)
  assertTrue(nav.homeReset);assertEquals(raised+1,nav.windowFocus)
 }

 @Test fun home_on_the_shelf_leaves_the_apps_row_alone(){
  val nav=TvNav()
  nav.goHome(HomeRow.GAMES)
  assertFalse(nav.homeReset);assertEquals(HomeRow.GAMES,nav.homeRow)
 }

 @Test fun the_first_tab_holds_its_start_edge_as_it_grows(){
  // Scaled about its centre by 1.16, a 200 px tab grows 16 px each side: it moves 16 px toward its end.
  assertEquals(16f,startHold(1.16f,1f,200f,false),0.001f)
  assertEquals(-16f,startHold(1.16f,1f,200f,true),0.001f)
  assertEquals(8f,startHold(1.16f,0.5f,200f,false),0.001f)
  assertEquals(0f,startHold(1f,1f,200f,false),0.001f)
 }
}
