package app.mygs.receiver.tv

import app.mygs.core.library.Game
import org.junit.Assert.*
import org.junit.Test

class LauncherBackdropTest{
 @Test fun pending_art_keeps_the_previous_picture_until_the_new_result(){
  assertEquals("old",backdropWhilePending("old",null,pending=true))
  assertEquals("new",backdropWhilePending("old","new",pending=false))
  assertNull(backdropWhilePending("old",null,pending=false))
 }

 @Test fun preloads_are_only_the_adjacent_games_in_shelf_order(){
  val first=Game("host","a","A","a",true,true,false,"steam",false)
  val games=listOf(first,first.copy(id="b"),first.copy(id="c"),first.copy(id="d"))
  assertEquals(listOf("c","a"),backdropNeighbours(games,games[1].copy(running=true)).map{it.id})
  assertEquals(listOf("b"),backdropNeighbours(games,first).map{it.id})
  assertEquals(listOf("c"),backdropNeighbours(games,games.last()).map{it.id})
  assertTrue(backdropNeighbours(games,first.copy(hostId="other")).isEmpty())
 }
}
