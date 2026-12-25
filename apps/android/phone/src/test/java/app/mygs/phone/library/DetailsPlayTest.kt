package app.mygs.phone.library

import app.mygs.core.library.Filters
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.library.shelf
import org.junit.Assert.*
import org.junit.Test

class DetailsPlayTest {
 @Test fun details_play_starts_the_copy_shown_not_the_best_one(){
  val a=Game("a","1".repeat(64),"Hades","k",true,true,false,"steam",false)
  val b=Game("b","2".repeat(64),"Hades","k",true,true,false,"steam",false)
  val t=Title("k","Hades",listOf(a,b))
  val online={_:String->true}
  assertEquals(a,t.best(online=online))
  // The host filter shows the copy on b; Play must start that one.
  val s=shelf(listOf(t),Filters(host="b"),online,jobs={emptyList()}).single()
  assertEquals(b,s.game)
  assertEquals(b,detailsPlay(s,online=true))
  // Not ready and not running on an online host: Open, no play target.
  assertNull(detailsPlay(s.copy(game=b.copy(ready=false)),online=true))
 }

 @Test fun a_game_playing_on_its_host_needs_an_online_host_for_play(){
  val local=Game("a","1".repeat(64),"Hades","k",true,true,false,"steam",false,playedOnHost=true)
  val title=Title("k","Hades",listOf(local))
  val shown=shelf(listOf(title),Filters(),{true},jobs={emptyList()}).single()
  assertEquals(local,detailsPlay(shown,online=true))
  assertNull(detailsPlay(shown,online=false))
 }
}
