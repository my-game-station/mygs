package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class AppOrderTest {
 private fun apps(vararg p:String)=p.map{HomeApp(it,it.uppercase())}

 @Test fun savedOrderFirst(){
  assertEquals(apps("c","a","b"),arrangeApps(apps("b","a","c"),listOf("c","a"),emptySet()))
 }

 @Test fun unknownAndRemovedPackages(){
  assertEquals(apps("a","z"),arrangeApps(apps("a","z"),listOf("gone","a"),emptySet()))
 }

 @Test fun newAppsAppendByLabelIgnoringCase(){
  val installed=listOf(HomeApp("x","beta"),HomeApp("y","Alpha"))
  assertEquals(listOf("y","x"),arrangeApps(installed,emptyList(),emptySet()).map{it.pkg})
 }

 @Test fun hiddenDropped(){
  assertEquals(apps("b"),arrangeApps(apps("a","b"),emptyList(),setOf("a")))
 }

 @Test fun moveClamps(){
  assertEquals(listOf("a","b","c"),moveApp(listOf("a","b","c"),"a",-1))
  assertEquals(listOf("b","a","c"),moveApp(listOf("a","b","c"),"a",1))
  assertEquals(listOf("a","b","c"),moveApp(listOf("a","b","c"),"c",1))
  assertEquals(listOf("a","b","c"),moveApp(listOf("a","b","c"),"missing",1))
 }
 @Test fun moveStepsPastTheShownNeighbour(){
  // Filtered or searched, "c" is next to "a" on the row: one step puts it before "a", past the hidden "b".
  assertEquals(listOf("c","a","b"),moveApp(listOf("a","b","c"),"c",-1,listOf("a","c")))
  assertEquals(listOf("b","c","a"),moveApp(listOf("a","b","c"),"a",1,listOf("a","c")))
  assertEquals(listOf("a","b","c"),moveApp(listOf("a","b","c"),"a",-1,listOf("a","c")))
 }
 @Test fun eachStepSwapsOneNeighbour(){
  // Held Right carries "a" along the row: every step trades places with the next app only, then Left brings it back.
  var order=listOf("a","b","c","d")
  val seen=mutableListOf(order)
  repeat(4){order=moveApp(order,"a",1);seen+=order}
  assertEquals(listOf(listOf("a","b","c","d"),listOf("b","a","c","d"),listOf("b","c","a","d"),listOf("b","c","d","a"),listOf("b","c","d","a")),seen)
  repeat(3){order=moveApp(order,"a",-1)}
  assertEquals(listOf("a","b","c","d"),order)
 }
 @Test fun shownHiddenAppsMoveLikeOthers(){
  // Show hidden lays out every app; a hidden one keeps its place in the saved order and moves past its neighbours.
  val row=arrangeApps(apps("a","b","c"),listOf("a","b","c"),emptySet()).map{it.pkg}
  assertEquals(listOf("a","c","b"),moveApp(row,"b",1))
 }
 @Test fun searchMatchesLabel(){
  assertEquals(true,appMatches(HomeApp("x","SmartTube"),"tube"))
  assertEquals(false,appMatches(HomeApp("x","SmartTube"),"jelly"))
  assertEquals(true,appMatches(HomeApp("x","SmartTube"),""))
 }
 @Test fun moveKeys(){
  // A keeps the new place; B, Back and Escape put the app back where it started; the rest stay with the move.
  assertEquals(MoveKey.LEFT,moveKey(android.view.KeyEvent.KEYCODE_DPAD_LEFT))
  assertEquals(MoveKey.RIGHT,moveKey(android.view.KeyEvent.KEYCODE_DPAD_RIGHT))
  for(k in listOf(android.view.KeyEvent.KEYCODE_DPAD_CENTER,android.view.KeyEvent.KEYCODE_ENTER,android.view.KeyEvent.KEYCODE_BUTTON_A))assertEquals(MoveKey.PUT,moveKey(k))
  for(k in listOf(android.view.KeyEvent.KEYCODE_BACK,android.view.KeyEvent.KEYCODE_BUTTON_B,android.view.KeyEvent.KEYCODE_ESCAPE))assertEquals(MoveKey.CANCEL,moveKey(k))
  assertEquals(MoveKey.OTHER,moveKey(android.view.KeyEvent.KEYCODE_DPAD_UP))
 }

 @Test fun rowShade(){
  val c=androidx.compose.ui.graphics.Color(0.8f,0.4f,0.2f)
  assertEquals(c,shaded(c,0f))
  assertEquals(null,shadeFilter(0f))
  val half=shaded(c,0.5f)
  assertEquals(0.4f,half.red,0.01f);assertEquals(0.2f,half.green,0.01f);assertEquals(1f,half.alpha,0.001f)

  // A dimming row redraws every frame: the filter for a shade is made once, not per draw.
  val f=shadeFilter(0.5f)
  assertTrue(f!=null&&f===shadeFilter(0.5f))
  assertTrue(shadeFilter(0.001f)!=null)
 }
}
