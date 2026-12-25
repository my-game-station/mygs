package app.mygs.phone.questions

import android.view.KeyEvent
import app.mygs.core.asks.JoinAsk
import app.mygs.core.group.GroupStatus
import app.mygs.core.group.GroupView
import app.mygs.core.group.Me
import app.mygs.core.group.Screen
import app.mygs.phone.R
import app.mygs.phone.entersThenActs
import org.junit.Assert.*
import org.junit.Test
import app.mygs.core.library.Game
import app.mygs.phone.asksFirst

class QuestionsTest {
 private fun status(group:String?)=GroupStatus(Me("me","Pixel","phone"),group?.let{GroupView("g",it,emptyList())},emptyList(),null,1,false)

 @Test fun a_join_request_is_named_as_its_window_is(){
  val asked=Screen.Approving("r","studybook",listOf(1,2,3),null)
  assertEquals(JoinAsk("r","studybook wants to join the Home group","Home group"),joinAsk(asked,status("Home")))
  // Both alone: no group to name yet.
  assertEquals(JoinAsk("r","studybook wants to pair",""),joinAsk(asked,status(null)))
  assertEquals(JoinAsk("i","Join the Home group?","GamingPc"),joinAsk(Screen.Invited("i","Home","GamingPc",listOf(1,2,3)),null))
  // This phone's own ask, and the pages, are no request to answer.
  for(s in listOf(Screen.Asking(7,"studybook",90),Screen.Alone(),Screen.Removed))assertNull(joinAsk(s,status("Home")))
 }

 @Test fun only_a_new_start_of_a_game_that_asks_asks_first(){
  val g=Game("h","a".repeat(64),"G","g",true,true,false,"port",false)
  assertFalse(asksFirst(g,null));assertTrue(asksFirst(g.copy(asks=true),null))
  assertFalse("Resume",asksFirst(g.copy(asks=true,running=true),null));assertFalse("an answered launch question",asksFirst(g.copy(asks=true),"cloud-local"))
 }

 @Test fun select_opens_notifications_also_while_nothing_is_focused(){
  assertTrue(entersThenActs(KeyEvent.KEYCODE_BUTTON_SELECT,down=true,repeat=0,focused=false))
 }

 @Test fun every_controller_has_its_own_select_mark(){
  assertEquals(R.drawable.pad_ps_select,selectMark("dualsense_edge"));assertEquals(R.drawable.pad_ps4_select,selectMark("dualshock4"))
  assertEquals(R.drawable.pad_switch_select,selectMark("switch_pro"));assertEquals(R.drawable.pad_steam_select,selectMark("steam"))
  assertEquals(R.drawable.pad_xbox_select,selectMark("generic"))
 }
}
