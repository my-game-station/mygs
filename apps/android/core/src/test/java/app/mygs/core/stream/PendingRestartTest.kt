package app.mygs.core.stream

import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.FakePrefs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PendingRestartTest {
 private val restart=listOf("picture:hdr","streaming:codec","streaming:audio_channels","picture:resolution")

 @Test fun the_rows_that_differ_from_the_start_are_pending_in_row_order(){
  val s=ClientSettings(FakePrefs())
  val pending=PendingRestart(restartValues(s))
  assertTrue(pending.rows(restartValues(s),restart).isEmpty())
  s.changeAudioChannels("5.1");s.changeHdr(false)
  assertEquals(listOf("picture:hdr","streaming:audio_channels"),pending.rows(restartValues(s),restart))
  // Back to the value the game runs with: nothing is owed.
  s.changeHdr(true)
  assertEquals(listOf("streaming:audio_channels"),pending.rows(restartValues(s),restart))
  // Only a row that is restart-class now counts: the TV changes Resolution live on some games.
  s.changeExactResolution("1280x720")
  assertEquals(listOf("streaming:audio_channels"),pending.rows(restartValues(s),listOf("streaming:audio_channels")))
  assertEquals(listOf("streaming:audio_channels","picture:resolution"),pending.rows(restartValues(s),restart))
  // A key twice (Resolution and Custom size share one value) is named once.
  assertEquals(listOf("picture:resolution"),pending.rows(restartValues(s),listOf("picture:resolution","picture:resolution")))
 }

 @Test fun the_prompt_shows_only_when_the_pending_values_changed_since_later(){
  val s=ClientSettings(FakePrefs())
  val pending=PendingRestart(restartValues(s))
  fun prompt()=pending.prompt(restartValues(s),restart)
  assertTrue(prompt().isEmpty())
  s.changeHdr(false)
  assertEquals(listOf("picture:hdr"),prompt())
  // Not answered (the overlay closed another way): asked again.
  assertEquals(listOf("picture:hdr"),prompt())
  pending.later(restartValues(s),restart)
  assertTrue(prompt().isEmpty())
  // The row keeps its status all the while.
  assertEquals(listOf("picture:hdr"),pending.rows(restartValues(s),restart))
  // Another restart value changed: the prompt names every pending row.
  s.changeCodec("av1")
  assertEquals(listOf("picture:hdr","streaming:codec"),prompt())
  pending.later(restartValues(s),restart)
  assertTrue(prompt().isEmpty())
  // The same row changed to yet another value counts as a change.
  s.changeCodec("hevc")
  assertEquals(listOf("picture:hdr","streaming:codec"),prompt())
  pending.later(restartValues(s),restart)
  // Everything back as the game started: nothing to ask and nothing pending.
  s.changeCodec("auto");s.changeHdr(true)
  assertTrue(prompt().isEmpty());assertTrue(pending.rows(restartValues(s),restart).isEmpty())
 }

 @Test fun a_later_holds_while_some_rows_are_not_drawn(){
  val s=ClientSettings(FakePrefs())
  val pending=PendingRestart(restartValues(s))
  s.changeHdr(false);s.changeCodec("av1")
  pending.later(restartValues(s),restart)
  // The TV's page has not arrived: only Video codec is drawn. Nothing changed since Later.
  val codec=listOf("streaming:codec")
  assertTrue(pending.prompt(restartValues(s),codec).isEmpty())
  pending.later(restartValues(s),codec)
  // The page arrived: HDR's Later is still kept.
  assertTrue(pending.prompt(restartValues(s),restart).isEmpty())
  // A new value of a drawn row asks again and names every pending row.
  s.changeCodec("hevc")
  assertEquals(listOf("streaming:codec"),pending.prompt(restartValues(s),codec))
  assertEquals(listOf("picture:hdr","streaming:codec"),pending.prompt(restartValues(s),restart))
 }

 @Test fun a_value_the_running_game_took_is_no_longer_pending(){
  val s=ClientSettings(FakePrefs())
  val pending=PendingRestart(restartValues(s))
  s.saveLive(mapOf("display.resolution" to "1600x900","display.fps" to 50))
  assertEquals(listOf("picture:resolution"),pending.rows(restartValues(s),restart))
  pending.applied(listOf("picture:resolution","picture:fps"),restartValues(s))
  assertTrue(pending.rows(restartValues(s),restart+"picture:fps").isEmpty())
 }

 @Test fun audio_codec_owes_a_restart_only_to_or_from_dolby(){
  val s=ClientSettings(FakePrefs())
  val pending=PendingRestart(restartValues(s))
  s.changeAudioCodec("pcm")
  assertTrue(pending.rows(restartValues(s),listOf("streaming:audio")).isEmpty())
  s.changeAudioCodec("dolby")
  assertEquals(listOf("streaming:audio"),pending.rows(restartValues(s),listOf("streaming:audio")))
 }
}
