package app.mygs.receiver.tv

import app.mygs.receiver.tv.GuideHold.Action
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Guide while a game plays: the press opens the overlay, a hold goes to the game, an open overlay closes at once. */
class GuideHoldTest {
 private var t=0L
 private val g=GuideHold{t}

 @Test fun a_short_press_opens_on_release_and_nothing_happens_on_the_press(){
  assertEquals(Action.SWALLOW,g.key(true,false))
  t+=GuideHold.LONG_MS-1;assertEquals(Action.SWALLOW,g.due())
  assertEquals(Action.OPEN,g.key(false,false))
  t+=GuideHold.LONG_MS;assertEquals(Action.SWALLOW,g.due())
 }
 @Test fun still_held_after_the_limit_it_goes_to_the_game_without_the_release_and_never_opens(){
  assertEquals(Action.SWALLOW,g.key(true,false))
  t+=GuideHold.LONG_MS;assertEquals(Action.TO_GAME,g.due())
  // Once only, and the late release does nothing.
  assertEquals(Action.SWALLOW,g.due());t+=500;assertEquals(Action.SWALLOW,g.key(false,false))
 }
 @Test fun an_open_overlay_closes_on_the_press_and_holding_on_sends_nothing(){
  assertEquals(Action.CLOSE,g.key(true,true))
  t+=GuideHold.LONG_MS*2;assertEquals(Action.SWALLOW,g.due());assertEquals(Action.SWALLOW,g.key(false,false))
 }
 @Test fun nothing_happens_once_the_overlay_opened_another_way_or_the_keys_were_reset(){
  g.key(true,false);assertEquals(Action.SWALLOW,g.key(false,true))
  g.key(true,false);g.reset();t+=GuideHold.LONG_MS;assertEquals(Action.SWALLOW,g.due());assertEquals(Action.SWALLOW,g.key(false,false))
 }
 // A button mapper keeps the release of a short press and starts MyGS: the launch is the release.
 @Test fun a_launch_while_guide_is_down_opens_like_the_release(){
  g.key(true,false);t+=150;assertEquals(Action.OPEN,g.relaunch(false))
  t+=GuideHold.LONG_MS;assertEquals(Action.SWALLOW,g.due())
  // With nothing held, or after the press closed the overlay, a launch does nothing.
  assertEquals(Action.SWALLOW,g.relaunch(false))
  g.key(true,true);assertEquals(Action.SWALLOW,g.relaunch(false))
 }
 @Test fun a_press_numbered_as_a_repeat_is_new_when_its_down_time_is(){
  assertTrue(g.fresh(true,0,100));assertTrue(!g.fresh(true,1,100))
  assertTrue(g.fresh(true,2,500));assertTrue(!g.fresh(true,3,500));assertTrue(g.fresh(false,0,500))
  assertTrue(java.io.File("src/main/java/app/mygs/receiver/tv/TvActivity.kt").readText().contains("setIntent(intent);app.player.relaunched();openLink(intent)"))
 }
 // The wiring: the hold reaches the game from TvPlayer, and the overlay's Controls tab has the Guide button row.
 @Test fun the_player_forwards_the_hold_and_the_overlay_passes_the_guide_button(){
  val player=java.io.File("src/main/java/app/mygs/receiver/tv/TvPlayer.kt").readText()
  assertTrue(player.contains("guide.due()==GuideHold.Action.TO_GAME"))
  assertTrue(player.contains("guideTap(e.deviceId,e.source)"))
  // The row only with a controller attached, through the restart prompt as Keyboard goes, and never from an unplugged controller.
  assertTrue(java.io.File("src/main/java/app/mygs/receiver/tv/PlayOverlay.kt").readText().contains("guide=if(player.hasPad)player::guideButton else null,"))
  assertTrue(player.contains("fun guideButton()=closeThen{"))
  assertTrue(player.contains("val hasPad get()=lastPad!=null||input.driverPads.isNotEmpty()||joystick()!=null"))
  assertTrue(player.contains("if(lastPad?.deviceId==id)lastPad=null"))
 }
}
