package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class OpenedGameTest {
 private fun game(host:String,installed:Boolean=true)=Game(host,"a".repeat(64),"Hades","k",installed,installed,false,"steam",false)

 @Test fun a_page_tells_a_host_once_while_it_stays_open(){
  val page=OpenedGame()
  assertTrue(page.open(game("den"),online=true))
  // Drawn again, turned, or its host lost and found.
  assertFalse(page.open(game("den"),online=true))
  assertFalse(page.open(game("den"),online=false));assertFalse(page.open(game("den"),online=true))
  // Another copy chosen: its host hears it once, the first one not again.
  assertTrue(page.open(game("laptop"),online=true));assertFalse(page.open(game("den"),online=true))
 }
 @Test fun leaving_tells_the_hosts_that_heard_and_each_opening_counts(){
  val page=OpenedGame()
  // Nothing was told for a cover that is only selected, or a page whose host never heard it.
  assertEquals(emptyList<Game>(),page.left())
  assertFalse(page.open(game("away"),online=false));assertEquals(emptyList<Game>(),page.left())
  page.open(game("den"),online=true);page.open(game("laptop"),online=true)
  assertEquals(listOf("den","laptop"),page.left().map{it.hostId});assertEquals(emptyList<Game>(),page.left())
  assertTrue(page.open(game("den"),online=true))
 }
 @Test fun only_a_host_that_has_the_game_and_answers_is_told_once_it_does(){
  val page=OpenedGame()
  assertFalse(page.open(game("den",installed=false),online=true))
  assertFalse(page.open(game("den"),online=false));assertTrue(page.open(game("den"),online=true))
  assertEquals("/mygs/v1/games/${"a".repeat(64)}/opened",openedPath(game("den")))
 }
}
