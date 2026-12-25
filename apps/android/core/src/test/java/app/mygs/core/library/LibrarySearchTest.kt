package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Test

class LibrarySearchTest {
 private fun title(name:String)=Title("h:$name",name,listOf(Game("h",name,name,"",true,true,false,"steam",false)))

 @Test fun search_ignores_case_and_accents(){
  val all=listOf(title("Pokémon Legends"),title("Hades"),title("ÉLDEN Ring"))
  assertEquals(listOf("Pokémon Legends"),search(all,"pokemon").map{it.name})
  assertEquals(listOf("ÉLDEN Ring"),search(all,"elden r").map{it.name})
  assertEquals(listOf("Hades"),search(all,"  HADÈS ").map{it.name})
  // An empty query keeps every title, in order.
  assertEquals(all,search(all,""))
 }
}
