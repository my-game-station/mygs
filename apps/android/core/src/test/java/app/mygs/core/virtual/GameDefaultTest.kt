package app.mygs.core.virtual

import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.settings.FakePrefs
import org.junit.Assert.*
import org.junit.Test

class GameDefaultTest {
 private fun copy(host:String,id:Char,sourceId:String="620")=Game(host,id.toString().repeat(64),"Portal 2","name:portal 2",true,true,false,"steam",false,sourceId)

 @Test fun a_saved_choice_survives_the_title_key_flipping_between_sessions() {
  val a=copy("a",'1');val b=copy("b",'2')
  val store=VirtualControllers(FakePrefs())
  // First session: the key came from host a's copy.
  val first=Title("a:${a.id}","Portal 2",listOf(a,b))
  assertEquals("steam:620",gameDefaultKey(first))
  assertTrue(setGameDefault(store,first,"default-ps5"))
  // Next session: host b answered first, so the title key is b's copy.
  assertEquals("default-ps5",gameDefaultFor(store,Title("b:${b.id}","Portal 2",listOf(b,a))))
 }

 @Test fun a_game_without_a_store_id_uses_its_title_key_and_older_saves_still_load() {
  val local=copy("a",'3',sourceId="")
  val t=Title("a:${local.id}","Portal 2",listOf(local))
  assertEquals(t.key,gameDefaultKey(t))
  val store=VirtualControllers(FakePrefs())
  // Saved by the first build under a copy's hostId:id.
  val withStore=copy("a",'1');store.setDefault("a:${withStore.id}","default-kbm")
  assertEquals("default-kbm",gameDefaultFor(store,Title("x","Portal 2",listOf(withStore))))
  assertNull(gameDefaultFor(store,t))
 }
}
