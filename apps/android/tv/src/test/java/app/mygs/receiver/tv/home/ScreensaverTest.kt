package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Test

class ScreensaverTest {
 @Test fun stagesFollowTheTimings(){
  assertEquals(DreamStage.SLIDESHOW,dreamStage(0));assertEquals(DreamStage.DIMMED,dreamStage(DIM_AFTER_MS))
  assertEquals(DreamStage.DIMMED,dreamStage(BLACK_AFTER_MS-1));assertEquals(DreamStage.ALWAYS_ON,dreamStage(BLACK_AFTER_MS))
 }
 @Test fun driftCyclesEachMinute(){assertEquals(listOf(-8,-4,0,4,8,-8),(0..5).map{driftDp(it*60_000L)})}
 @Test fun bounceGoesToAndFroWithinTheScreen(){
  // 100 px of room at 10 px/s: the far edge after 10 s, back home after 20 s.
  assertEquals(listOf(0,50,100,50,0),listOf(0L,5_000,10_000,15_000,20_000).map{bounce(it,10f,150,50)})
  assertEquals(0,bounce(5_000,10f,40,50))
 }
 @Test fun slidesAreTheCachedBackgroundsOnly(){
  val art=kotlin.io.path.createTempDirectory().toFile();val host=java.io.File(art,"h").apply{mkdirs()}
  listOf("g1-background","g1-background.etag","g1-backdrop","g2-cover","g3-backdrop","g4-background.tmp").forEach{java.io.File(host,it).writeText("x")}
  assertEquals(listOf("g1-background","g3-backdrop"),cachedBackgrounds(art).map{it.name})
  art.deleteRecursively()
 }
 @Test fun glowFadesToNothingAtItsOwnEdge(){
  val a=GLOW_STOPS.map{it.second.alpha};val at=GLOW_STOPS.map{it.first}
  assertEquals(0f,at.first());assertEquals(1f,at.last());assertEquals(0f,a.last())
  org.junit.Assert.assertTrue(a.zipWithNext().all{(x,y)->y<=x})
  // The clock's corners fall inside the oval, so the darker middle covers the text.
  val (rx,ry)=glowRadii(600f,300f)
  org.junit.Assert.assertTrue((300f/rx)*(300f/rx)+(150f/ry)*(150f/ry)<1f)
 }
}
