package app.mygs.core.stream

import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticPattern
import app.mygs.receiver.HapticRouter
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Typing on the soft keyboard: starting it lets go of the game's input once; the overlay and a stop end it. */
class TypingStateTest {
 private object Still:HapticActuator {
  override val available=false
  override val amplitudeControl=false
  override fun play(pattern:HapticPattern){}
  override fun cancel(){}
 }
 private class Player:StreamPlayer(HapticRouter(Still){0L}) {
  var started=0
  override fun send(action:JSONObject){}
  override fun liveCommand(json:String)=true
  override fun typingStarted(){started++}
  fun playing()=apply{adopt(1,TestPlayer.HOST,JSONObject(TestPlayer.DISPLAY));phase=Phase.Playing(TestPlayer.TITLE,TestPlayer.GAME)}
 }
 @Test fun theOverlayEndsTyping(){
  val p=Player().playing()
  p.typing=true;p.typing=true
  assertEquals(1,p.started)
  p.openMenu()
  assertTrue(p.menu);assertFalse(p.typing)
 }
 @Test fun typingNeverStartsUnderTheOverlay(){
  val p=Player().playing()
  p.openMenu();p.typing=true
  assertFalse(p.typing);assertEquals(0,p.started)
 }
 @Test fun aStopEndsTyping(){
  val p=Player().playing()
  p.typing=true;p.close()
  assertFalse(p.typing)
 }
}
