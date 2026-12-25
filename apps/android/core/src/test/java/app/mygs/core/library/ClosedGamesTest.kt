package app.mygs.core.library

import app.mygs.core.hosts.PairedHost
import app.mygs.core.settings.FakePrefs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** A game closed from this device shows as closed at once, and what the host really runs comes back. */
class ClosedGamesTest {
 private fun game(host:String,id:String,running:Boolean)=Game(host,id,id,"name:$id",true,true,running,"steam",false)
 private val busy=listOf(game("h","hades",true),game("h","celeste",false))
 private val idle=ClosedGames.notRunning(busy)

 @Test fun a_host_still_closing_the_game_is_not_shown_as_running(){
  var now=0L;val closed=ClosedGames{now}
  // Left without closing: the host's word stands.
  assertSame(busy,closed.shown("h",busy))
  closed.closed("h")
  // The host is still taking it down (a 0.31.0 host lists it until then).
  assertEquals(idle,closed.shown("h",busy))
  // Another host's running game is its own.
  val other=listOf(game("o","hades",true));assertSame(other,closed.shown("o",other))
  now=ClosedGames.HOLD_MS-1;assertEquals(idle,closed.shown("h",busy))
  // The host says it is down: from here its word stands again, also for a game started after.
  assertSame(idle,closed.shown("h",idle))
  assertSame(busy,closed.shown("h",busy))
 }

 @Test fun a_failed_close_and_a_host_that_never_closes_show_the_game_again(){
  var now=0L;val closed=ClosedGames{now}
  closed.closed("h");closed.failed("h")
  assertSame(busy,closed.shown("h",busy))
  closed.closed("h");now=ClosedGames.HOLD_MS
  assertSame(busy,closed.shown("h",busy))
  // A game started here meanwhile is not held back after it.
  closed.closed("h");closed.clear()
  assertSame(busy,closed.shown("h",busy))
 }

 @Test fun the_library_shows_a_closed_game_as_not_running_before_the_host_answers(){
  val host=PairedHost("h","Den","127.0.0.1:1",byteArrayOf(1))
    val model=LibraryModel({listOf(host)},{},{it()})
  model.preview(listOf(HostView(host,HostStatus.ONLINE,busy,etag="e")))
  assertTrue(model.titles.first{it.name=="hades"}.running)
  model.closed("h")
  assertFalse(model.titles.any{it.running})
  // The next answer must be the full list, not "unchanged" against a list that said running.
  assertEquals(null,model.views.single().etag)
  model.close()
 }
}
