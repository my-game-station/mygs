package app.mygs.core.stream

import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticPattern
import app.mygs.receiver.HapticRouter
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The in-play prompts tell the player when they show and close: the TV gives the controller to them in between. */
class PromptInputTest {
 private object Still:HapticActuator {
  override val available=false
  override val amplitudeControl=false
  override fun play(pattern:HapticPattern){}
  override fun cancel(){}
 }
 private class Player:StreamPlayer(HapticRouter(Still){0L}) {
  val events=mutableListOf<String>()
  override fun send(action:JSONObject){}
  override fun liveCommand(json:String)=true
  override fun promptShown(){events+="shown"}
  override fun promptClosed(){events+="closed"}
  fun playing()=apply{adopt(1,TestPlayer.HOST,JSONObject(TestPlayer.DISPLAY));phase=Phase.Playing(TestPlayer.TITLE,TestPlayer.GAME)}
 }
 private val ask="""{"ok":true,"mygs_action":"resolution_status","mode":"settings","game":[3840,2160],"stream":[1920,1080],"ask":true}"""
 @Test fun theResolutionPromptShowsAndClosesOnceAndTheGameGetsInputAgainAfter(){
  val p=Player().playing()
  p.control(ask)
  assertTrue(p.prompting);assertEquals(listOf("shown"),p.events)
  p.answerResolution(false)
  assertFalse(p.prompting);assertEquals(listOf("shown","closed"),p.events)
 }
}
