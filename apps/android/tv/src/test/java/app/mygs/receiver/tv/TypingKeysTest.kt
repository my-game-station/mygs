package app.mygs.receiver.tv

import app.mygs.receiver.PadBit
import app.mygs.receiver.tv.TypingKeys.Route
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The controller on the soft keyboard: d-pad moves, A presses, B closes, nothing reaches the game; Select + Y held opens it. */
class TypingKeysTest {
 private val a=96;private val b=97;private val y=100;private val up=19;private val center=23

 @Test fun theDpadMovesAPressesBClosesAndOtherButtonsDoNothing(){
  assertEquals(Route.PASS,TypingKeys.route(PadBit.UP,up))
  // The DPAD_CENTER the app sends for A is a d-pad key too, never another A.
  assertEquals(Route.PASS,TypingKeys.route(PadBit.SOUTH,center))
  assertEquals(Route.PRESS,TypingKeys.route(PadBit.SOUTH,a))
  assertEquals(Route.CLOSE,TypingKeys.route(PadBit.EAST,b))
  assertEquals(Route.NOTHING,TypingKeys.route(PadBit.NORTH,y))
  assertEquals(Route.NOTHING,TypingKeys.route(PadBit.START,108))
 }

 @Test fun selectAndYHeldForTheWaitOpensTheKeyboard(){
  var held=0
  val hold=ComboHold(TypingKeys.COMBO)
  val holds={mask:Int->held and mask==mask}
  held=1 shl PadBit.SELECT;assertNull(hold.update(holds))
  held=held or (1 shl PadBit.NORTH);assertEquals(true,hold.update(holds))
  assertTrue(hold.due(holds))
  // Y let go before the second: the wait is cancelled and nothing opens.
  held=1 shl PadBit.SELECT;assertEquals(false,hold.update(holds));assertFalse(hold.due(holds))
  // Select + Start is the overlay's, not the keyboard's.
  held=(1 shl PadBit.SELECT) or (1 shl PadBit.START);assertNull(hold.update(holds))
 }

 // The wiring: while typing the player hands controller keys and motion to the activity, Guide is decided before.
 @Test fun whileTypingThePlayerLeavesTheControllerAndGuideStillOpensTheOverlay(){
  val player=java.io.File("src/main/java/app/mygs/receiver/tv/TvPlayer.kt").readText()
  val guide=player.indexOf("if(bit==PadBit.GUIDE)");val typing=player.indexOf("if(typing&&bit>=0)return false")
  assertTrue(guide>=0&&typing>guide)
  // Typing lets go of what the game holds; a prompt ends it; the stick is blocked until centred; a Guide hold taps nothing.
  assertTrue(player.contains("override fun typingStarted(){keysReset();input.clear();inputChanged(now=true)}"))
  assertTrue(player.contains("override fun promptShown(){typing=false;"))
  assertTrue(player.contains("overlayStick.blocks(e.deviceId,pushed,menu||prompting||typing)"))
  assertTrue(player.contains("if(phase !is Phase.Playing||menu||watching||typing)return"))
  assertTrue(player.contains("if(phase !is Phase.Playing||menu||prompting||typing)return false"))
  assertTrue(player.contains("comboKeyboard=Runnable{if(keysCombo.due(input::anyPadHolds))openKeyboard()}"))
  val activity=java.io.File("src/main/java/app/mygs/receiver/tv/TvActivity.kt").readText()
  val key=activity.indexOf("if(app.player.key(e))return true");val route=activity.indexOf("TypingKeys.route(bit,e.keyCode)")
  assertTrue(key>=0&&route>key)
  assertTrue(activity.contains("if(app.player.typing&&app.player.active&&!app.player.menu)"))
  // A pad of the USB driver reaches the activity past the keyboard: its d-pad key is sent again so the keyboard sees it.
  assertTrue(activity.contains("TypingKeys.Route.PASS->{if(!app.player.input.driverPads.containsKey(e.deviceId))return false;"))
 }
}
