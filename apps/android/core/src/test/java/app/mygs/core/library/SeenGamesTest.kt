package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** The host's New mark: parsed, cleared by the launcher's moves, and hidden here until the host drops it. */
class SeenGamesTest {
 private val id="a".repeat(64)
 private fun game(host:String,isNew:Boolean)=Game(host,id,"Hades","name:hades",true,true,false,"steam",false,isNew=isNew)

 @Test fun new_is_parsed_and_its_absence_is_false(){
  val marked=parseLibrary("h","""{"games":[{"id":"$id","name":"Hades","new":true}]}""").first.single()
  assertTrue(marked.isNew)
  val old=parseLibrary("h","""{"games":[{"id":"$id","name":"Hades"}]}""").first.single()
  assertFalse(old.isNew)
 }

 @Test fun the_seen_route_is_only_for_a_marked_game_in_the_launcher(){
  assertEquals("/mygs/v1/games/$id/seen",seenPath(game("h",true),launcher=true))
  assertNull(seenPath(game("h",true),launcher=false))
  assertNull(seenPath(game("h",false),launcher=true))
 }

 @Test fun the_local_hide_wins_until_the_host_drops_the_mark(){
  val seen=SeenGames()
  val stale=listOf(game("h",true))
  assertSame(stale,seen.shown("h",stale))
  seen.seen("h",id)
  // A reply from before the host heard of it still marks it: hidden here.
  assertEquals(listOf(game("h",false)),seen.shown("h",stale))
  // Another host's copy is its own.
  val other=listOf(game("o",true));assertSame(other,seen.shown("o",other))
  // The host dropped it: from here its word stands, also when it marks the game again later.
  val cleared=listOf(game("h",false));assertSame(cleared,seen.shown("h",cleared))
  assertSame(stale,seen.shown("h",stale))
 }
 @Test fun a_failed_seen_request_shows_the_mark_again(){
  val seen=SeenGames()
  val stale=listOf(game("h",true))
  seen.seen("h",id)
  assertEquals(listOf(game("h",false)),seen.shown("h",stale))
  seen.failed("h",id)
  assertSame(stale,seen.shown("h",stale))
 }
}
