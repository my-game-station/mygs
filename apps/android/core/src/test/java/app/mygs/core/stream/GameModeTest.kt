package app.mygs.core.stream

import org.junit.Assert.assertEquals
import org.junit.Test

class GameModeTest {
 @Test fun stoppable_skips_self_home_keyboard_and_system_apps(){
  val apps=listOf(
   AppFacts("app.mygs.tv",false),
   AppFacts("com.spocky.projengmenu",false),
   AppFacts("com.google.android.inputmethod.latin",false),
   AppFacts("com.android.vending",true),
   AppFacts("org.smarttube.stable",false),
   AppFacts("com.analiti.fastest.android",false),
  )
  assertEquals(
   listOf("org.smarttube.stable","com.analiti.fastest.android"),
   GameMode.stoppable(apps,"app.mygs.tv","com.spocky.projengmenu","com.google.android.inputmethod.latin"),
  )
 }

 @Test fun empty_list_stops_nothing(){
  assertEquals(emptyList<String>(),GameMode.stoppable(emptyList(),"app.mygs.tv",null,null))
 }
}
