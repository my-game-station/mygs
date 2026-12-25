package app.mygs.receiver.tv

import app.mygs.core.settings.ClientSettings
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** A live overlay pick is saved into the game's settings, never into the TV's general ones (a matrix run plays on those). */
class LiveSaveTest {
 private val pick=mapOf<String,Any?>("display.resolution" to "1280x720")

 @Test fun a_stream_on_the_general_settings_leaves_them_unchanged(){
  val general=ClientSettings(FakePrefs())
  liveSave(general,general)(pick)
  assertNull(general.exactResolution)
 }

 @Test fun a_stream_on_the_games_settings_writes_the_game(){
  val general=ClientSettings(FakePrefs());val game=ClientSettings(FakePrefs())
  liveSave(game,general)(pick)
  assertEquals("1280x720",game.exactResolution)
  assertNull(general.exactResolution)
 }
}
