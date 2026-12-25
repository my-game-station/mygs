package app.mygs.phone

import android.view.KeyEvent
import androidx.compose.ui.unit.dp
import app.mygs.ui.TriggerKeys
import org.junit.Assert.*
import org.junit.Test

class NavRulesTest {
 @Test fun confirms_open_on_the_action_except_the_ones_that_delete_phone_data() {
  // A approves and B cancels; Remove and Delete keep focus on Cancel.
  assertEquals(setOf(Confirm.LEAVE_MYGS,Confirm.LEAVE_JOIN,Confirm.SAVE_CHANGES),Confirm.entries.filter{it.onAction}.toSet())
  assertFalse(Confirm.REMOVE_DEVICE.onAction)
  assertFalse(Confirm.DELETE_CONTROLLER.onAction)
  assertFalse(Confirm.TAKE_OVER.onAction)
  // Closing a game opens on Not now, as on the TV.
  assertFalse(Confirm.CLOSE_GAME.onAction)
 }

 @Test fun back_closes_the_innermost_thing_first() {
  val nav=PhoneNav()
  nav.go(Route.Game("g"));nav.gameSheet=PhoneNav.PANEL
  var listOpen=true
  nav.menuClose={listOpen=false}
  assertTrue(nav.back());assertFalse("the list closes first",listOpen);assertEquals(PhoneNav.PANEL,nav.gameSheet)
  assertTrue(nav.back());assertNull("then the sheet",nav.gameSheet);assertEquals(Route.Game("g"),nav.top)
  assertTrue(nav.back());assertEquals("then the screen",Route.Library,nav.top)
  nav.searching=true;nav.filterOpen=true
  assertTrue(nav.back());assertFalse("Filter & sort before the search",nav.filterOpen);assertTrue(nav.searching)
  assertTrue(nav.back());assertFalse(nav.searching)
  assertFalse("then the leave question",nav.back());assertTrue(nav.leaving)
 }

 @Test fun the_panel_and_the_joined_screen_close_their_question_before_the_sheet() {
  // Close game: B cancels "Close the game?" first, after an open list and the controller sheet.
  assertEquals(Closes.LIST,panelBack(listOpen=true,controllers=true,sure=true))
  assertEquals(Closes.CONTROLLERS,panelBack(listOpen=false,controllers=true,sure=true))
  assertEquals(Closes.QUESTION,panelBack(listOpen=false,controllers=false,sure=true))
  assertEquals(Closes.SHEET,panelBack(listOpen=false,controllers=false,sure=false))
  // The Advanced page: an open list there closes first, then B goes back to the tab's main list, then the panel closes.
  assertEquals(Closes.LIST,panelBack(listOpen=true,controllers=false,sure=false,advanced=true))
  assertEquals(Closes.ADVANCED,panelBack(listOpen=false,controllers=false,sure=false,advanced=true))
  // Joined: B closes "Leave the game?" before the sheet; with nothing open it opens the sheet.
  assertEquals(Closes.QUESTION,joinBack(sure=true,menu=true))
  assertEquals(Closes.SHEET,joinBack(sure=false,menu=true))
  assertEquals(Closes.OPEN,joinBack(sure=false,menu=false))
 }

 @Test fun shoulders_triggers_x_and_y_enter_first_and_still_act() {
  assertTrue(entersThenActs(KeyEvent.KEYCODE_BUTTON_R1,down=true,repeat=0,focused=false))
  assertTrue(entersThenActs(KeyEvent.KEYCODE_BUTTON_Y,down=true,repeat=0,focused=false))
  assertFalse("focus already inside",entersThenActs(KeyEvent.KEYCODE_BUTTON_X,down=true,repeat=0,focused=true))
  assertFalse("A is the root rule's",entersThenActs(KeyEvent.KEYCODE_BUTTON_A,down=true,repeat=0,focused=false))
  assertFalse("B stays Back",entersThenActs(KeyEvent.KEYCODE_BUTTON_B,down=true,repeat=0,focused=false))
 }

 @Test fun shoulders_do_nothing_while_a_sheet_or_a_list_is_open() {
  val nav=PhoneNav()
  nav.sheets=1
  assertFalse(nav.shift(1));assertEquals(Route.Library,nav.top)
  nav.sheets=0
  nav.menuClose={}
  assertFalse(nav.shift(1));assertEquals(Route.Library,nav.top)
  nav.menuClose=null
  assertTrue(nav.shift(1));assertEquals(Route.Downloads,nav.top)
 }

 @Test fun the_root_rule_focuses_the_open_sheet_before_the_screen() {
  val seen=mutableListOf<String>()
  val screen=Entry(false){seen+="screen";true}
  val sheet=Entry(true){seen+="sheet";true}
  val later=Entry(false){seen+="later";true}
  assertNull(entryOf(emptyList()))
  assertSame(screen,entryOf(listOf(screen)))
  assertSame("a sheet wins over a screen composed after it",sheet,entryOf(listOf(screen,sheet,later)))
  assertSame("the newest screen otherwise",later,entryOf(listOf(screen,later)))
 }

 @Test fun only_a_first_direction_or_a_with_nothing_focused_enters() {
  assertTrue(entersFirst(KeyEvent.KEYCODE_DPAD_DOWN,down=true,repeat=0,focused=false))
  assertTrue(entersFirst(KeyEvent.KEYCODE_BUTTON_A,down=true,repeat=0,focused=false))
  assertFalse("something holds focus",entersFirst(KeyEvent.KEYCODE_DPAD_DOWN,down=true,repeat=0,focused=true))
  assertFalse("the release",entersFirst(KeyEvent.KEYCODE_DPAD_DOWN,down=false,repeat=0,focused=false))
  assertFalse("a repeat",entersFirst(KeyEvent.KEYCODE_DPAD_DOWN,down=true,repeat=1,focused=false))
  assertFalse("B is Back",entersFirst(KeyEvent.KEYCODE_BUTTON_B,down=true,repeat=0,focused=false))
 }

 /** Every tap sounds, so a tap handler lives in [app.mygs.ui.tap] or phoneFocus, which play the cue. */
 @Test fun taps_cue_in_one_shared_place() {
  // SettingControls holds tap itself and the slider's drag, Phone.kt phoneFocus; the join menu, play and the group's circles (GroupScreens) cue in their callers.
  val shared=setOf("SettingControls.kt","Phone.kt","MenuButton.kt","GroupScreens.kt")
  val raw=Regex("detectTapGestures\\{[^}]|\\.clickable\\(")
  val hits=listOf("src/main","../ui-common/src/main").flatMap{root->java.io.File(root).walkTopDown().filter{it.extension=="kt"&&it.name !in shared&&raw.containsMatchIn(it.readText())}.map{it.name}.toList()}
  assertTrue(java.io.File("src/main").isDirectory)
  assertEquals(emptyList<String>(),hits)
 }

 @Test fun triggers_sent_as_axes_reach_the_screens_as_l2_and_r2() {
  val t=TriggerKeys()
  assertEquals(listOf(KeyEvent.KEYCODE_BUTTON_R2 to true),t.motion(5,0f,0.7f))
  assertEquals("held: no new press",emptyList<Pair<Int,Boolean>>(),t.motion(5,0f,0.5f))
  assertEquals(listOf(KeyEvent.KEYCODE_BUTTON_R2 to false),t.motion(5,0f,0.2f))
  // A pad that sends its own L2 key keeps it, and its axis makes no second press.
  assertFalse(t.key(6,KeyEvent.KEYCODE_BUTTON_L2))
  assertEquals(emptyList<Pair<Int,Boolean>>(),t.motion(6,0.9f,0f))
 }

 @Test fun a_rail_with_more_tabs_than_fit_cuts_one_in_half() {
  assertEquals(40.dp,railTab(348.dp,8))
  assertEquals("no rail",40.dp,railTab(348.dp,0))
  for(room in listOf(308,348,399))for(count in 1..12){
   val tab=railTab(room.dp,count);val step=(tab+2.dp).value;val all=count*step+10
   assertTrue("$room $count",tab>=40.dp)
   if(tab>40.dp)assertTrue("$room $count",all>room)
   // More below: the last tab in sight is cut through its middle, where its icon is.
   if(all>room)assertEquals("$room $count",0.5f,((room-6)/step)%1f,0.01f)
  }
 }
}
