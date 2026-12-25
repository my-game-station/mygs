package app.mygs.receiver.tv

import org.junit.Assert.*
import org.junit.Test
import app.mygs.core.library.HostStatus

class LauncherRevealTest{
 @Test fun awaitsListLayoutAllVisibleBannersAndGradient(){
  assertFalse(launcherReady(false,listOf("a"),setOf("a"),true))
  assertFalse(launcherReady(true,null,setOf("a"),true))
  assertFalse(launcherReady(true,listOf("a","b"),setOf("a","offscreen"),true))
  assertFalse(launcherReady(true,listOf("a","b"),setOf("a","b"),false))
  assertTrue(launcherReady(true,listOf("a","b"),setOf("a","b"),true))
  assertTrue(launcherReady(true,emptyList(),emptySet(),true))
  assertFalse(launcherReady(true,emptyList(),emptySet(),true,inputsKnown=false))
 }

 @Test fun holdsBothHalvesAndRepeatsThenDrainsInOrderOnlyOnce(){
  val keys=HeldStartKeys<String>(holding=true)
  val played=mutableListOf<String>()
  for(key in listOf("down","repeat","up"))assertTrue(keys.offer(key))
  assertTrue(played.isEmpty())
  keys.release(played::add)
  assertEquals(listOf("down","repeat","up"),played)
  assertFalse(keys.offer("next"))
  keys.release(played::add)
  assertEquals(3,played.size)
  assertFalse(HeldStartKeys<String>(holding=false).offer("warm start"))
 }

 @Test fun hiddenInputsDoNotHoldTheReveal(){
  assertTrue(launcherReady(true,emptyList(),emptySet(),true,inputsKnown=false,showInputs=false))
  assertFalse(launcherReady(true,emptyList(),emptySet(),true,inputsKnown=false,showInputs=true))
 }

 @Test fun shadowLayerKeepsTheTextMetricsAndFixedShadowWithTransparentGlyphs(){
  val style=Tv.Row.copy(textAlign=androidx.compose.ui.text.style.TextAlign.Center)
  val shadowed=startupShadowStyle(style,TextLift)
  assertEquals(androidx.compose.ui.graphics.Color.Transparent,shadowed.color)
  assertSame(TextLift,shadowed.shadow)
  assertEquals(style,shadowed.copy(color=style.color,shadow=null))
 }
 @Test fun gamesShowWithNoHostOrNoHostStillChecking(){
  val c=HostStatus.CHECKING;val off=HostStatus.OFFLINE
  assertTrue(gamesSettled(false,false,emptyList()))
  assertTrue(gamesSettled(false,false,listOf(off)))
  assertFalse(gamesSettled(false,false,listOf(c,off)))
  assertFalse(gamesSettled(true,false,emptyList()))
  assertTrue(gamesSettled(true,true,listOf(c)))
 }
}
