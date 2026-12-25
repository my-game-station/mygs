package app.mygs.receiver.tv

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue

class RowToolsTest {
 @Test fun onlyAFreshPressOpensTheTools(){
  assertTrue(opensRowTools(0,false,heldOnArrival=false,releasedSince=false))
  // A held key's repeat or long press stops on the first item.
  assertFalse(opensRowTools(1,false,false,false))
  assertFalse(opensRowTools(0,true,false,false))
  // The hold that brought focus here was never let go: a late repeat sent as a new press stops too.
  assertFalse(opensRowTools(0,false,heldOnArrival=true,releasedSince=false))
  assertTrue(opensRowTools(0,false,heldOnArrival=true,releasedSince=true))
 }

 @Test fun aHoldEndingOnTheFirstItemNeedsARelease(){
  val g=ToolsGate()
  // Held Left reaches the first item: no release yet.
  g.arrived(held=true,ups=4)
  assertFalse(g.opens(5,false,ups=4))
  assertFalse(g.opens(0,false,ups=4))
  // Let go, then a new Left.
  assertTrue(g.opens(0,false,ups=5))
  // Focus arrived with no key down (Back, a search result): the first Left opens them.
  g.arrived(held=false,ups=9)
  assertTrue(g.opens(0,false,ups=9))
 }

 @Test fun dotsBrightenOnTheFirstItemAndLeaveForTheTools(){
  assertEquals(DOTS_REST,toolDotsAlpha(focused=false,open=false))
  assertEquals(DOTS_LIT,toolDotsAlpha(focused=true,open=false))
  assertTrue(DOTS_LIT>DOTS_REST)
  assertEquals(0f,toolDotsAlpha(focused=true,open=true))
 }

 @Test fun eachDotSitsOnItsToolsRowAndTravelsToItsCentre(){
  // Three dots 9 apart, centred on the column; three tools 36 tall, 6 apart, centred on the column too.
  assertEquals(listOf(-9f,0f,9f),(0..2).map{toolDotY(it,3,9f)})
  assertEquals(listOf(-42f,0f,42f),(0..2).map{toolCentreY(it,3,36f,6f)})
  // The middle dot is already level with its tool: it only travels across and grows.
  assertEquals(0f,toolDotY(1,3,9f)-toolCentreY(1,3,36f,6f))
  // The centre runs straight from the dot to the tool.
  assertEquals(-24f,morphLerp(-24f,0f,0f));assertEquals(-12f,morphLerp(-24f,0f,0.5f));assertEquals(0f,morphLerp(-24f,0f,1f))
 }

 @Test fun theDotWidensIntoTheToolsPlateAndFades(){
  // A circle at the start: the corner is half the dot.
  assertEquals(2.5f,morphCorner(2.5f,8f,5f,5f,0f))
  // Halfway: never past half the short side while still small.
  assertEquals(5f,morphCorner(2.5f,8f,40f,10f,0.5f))
  // At the tools: the tool's own corner.
  assertEquals(8f,morphCorner(2.5f,8f,120f,36f,1f))
  assertEquals(DOTS_LIT,morphShapeAlpha(DOTS_LIT,0f));assertEquals(0f,morphShapeAlpha(DOTS_LIT,1f))
  assertEquals(TOOL_FROM,morphContentScale(0f));assertEquals(1f,morphContentScale(1f))
 }

 @Test fun reduceMotionCrossfadesInPlace(){
  // The dot stays a dot where it is; the tool waits at its place, whole: only the alphas change.
  assertEquals(0f,shapeMove(0.5f,reduced=true));assertEquals(1f,contentMove(0.5f,reduced=true))
  assertEquals(0.5f,shapeMove(0.5f,reduced=false));assertEquals(0.5f,contentMove(0.5f,reduced=false))
 }

 @Test fun theDotsSitNearerTheScreensEdgeThanTheContent(){
  assertTrue(TOOL_DOTS_GAP*2>=Tv.ContentStart)
 }

 @Test fun theRowSlidesOnlyByTheTools(){
  assertEquals(0.dp,rowToolsOffset(false))
  assertEquals(ROW_TOOLS_SHIFT,rowToolsOffset(true))
 }

 @Test fun onlyHiddenAppsShownByShowHiddenWearTheBadge(){
  val hidden=setOf("a")
  assertTrue(hiddenBadge("a",hidden,showHidden=true))
  assertFalse(hiddenBadge("b",hidden,showHidden=true))
  assertFalse(hiddenBadge("a",hidden,showHidden=false))
 }

 @Test fun aHiddenAppIsDarkenedInItsDrawAndStillDimsWithItsRow(){
  assertEquals(0.6f,hiddenShade(0f,true),1e-4f)
  assertEquals(0.3f,hiddenShade(0.3f,false),1e-4f)
  // A dimmed row darkens it further, never lighter than at rest.
  assertTrue(hiddenShade(0.5f,true)>hiddenShade(0f,true))
 }
 @Test fun theFirstItemDrawsTheDotsOnlyClosedAndAtRest()=kotlinx.coroutines.runBlocking{
  var open by androidx.compose.runtime.mutableStateOf(false)
  val m=ToolsMorph({open},0f)
  assertTrue(m.dotsOnItem)
  open=true;assertFalse(m.dotsOnItem);assertTrue(m.shown)
  m.p.snapTo(0.5f);open=false
  // Closing: the tools still draw the dots until the morph has landed.
  assertFalse(m.dotsOnItem);assertTrue(m.shown)
  m.p.snapTo(0f);assertTrue(m.dotsOnItem);assertFalse(m.shown)
 }
 @Test fun aClosedColumnIsNotPlacedOrFocusable()=kotlinx.coroutines.runBlocking{
  var open by androidx.compose.runtime.mutableStateOf(false)
  val m=ToolsMorph({open},0f)
  // Closed and at rest: composed but not placed, out of focus's reach.
  assertFalse(m.shown);assertFalse(m.takesFocus)
  open=true;assertTrue(m.shown);assertTrue(m.takesFocus)
  // Closing: still drawn as it morphs back, but no focus.
  m.p.snapTo(0.5f);open=false
  assertTrue(m.shown);assertFalse(m.takesFocus)
 }

 @Test fun theOpenShowsTheDotsTravelThroughItsFirstThird(){
  // About the first two frames on the TV: the shared curve was already half way, the open's is not.
  val early=50f/Motion.DRILL
  assertTrue(Motion.Easing.transform(early)>=0.45f)
  val open=toolsEasing(true)
  assertTrue(open.transform(early)<0.15f)
  val third=open.transform(1f/3)
  assertTrue(third>0.15f&&third<0.6f)
  assertEquals(1f,open.transform(1f),0.001f)
  // The close keeps the shared curve.
  assertTrue(toolsEasing(false)===Motion.Easing)
 }

 /** Frames at the given times (ms), recording the morph's value each frame draws. */
 private fun run(from:Float,to:Float,frames:List<Long>):List<Float> =kotlinx.coroutines.runBlocking{
  val a=androidx.compose.animation.core.Animatable(from);val seen=ArrayList<Float>();val times=ArrayDeque(frames)
  val clock=object:androidx.compose.runtime.MonotonicFrameClock{
   override suspend fun <R> withFrameNanos(onFrame:(Long)->R):R{seen.add(a.value);return onFrame(times.removeFirst()*1_000_000L)}
  }
  kotlinx.coroutines.withContext(clock){a.toolsTo(to,reduced=false)}
  seen.add(a.value);seen
 }

 @Test fun aCloseRunsFromTheToolsToTheDotsOverItsWholeDurationEvenAfterALongFirstFrame(){
  // Focus moved to the app first: the close's first frame runs 500 ms, past the whole close (round 9 on the TV).
  val stalled=run(1f,0f,listOf(0L,500L)+(1..60).map{500L+16*it})
  val smooth=run(1f,0f,(0..60).map{16L*it})
  for(seen in listOf(stalled,smooth)){
   assertEquals(1f,seen[1]);assertEquals(0f,seen.last())
   // Never back toward the tools, and seen in between for at least the close's duration at the frame cap.
   assertTrue(seen.zipWithNext().all{(a,b)->b<=a})
   assertTrue(seen.count{it>0f&&it<1f}>=(Motion.DRILL*1_000_000L/TOOLS_FRAME_CAP_NS).toInt()-1)
  }
  // The long frame (0 to 500 ms) played none of the close: the tools are still whole after it, and the next 16 ms frame
  // plays only 16 ms of the curve.
  assertEquals(1f,stalled[2]);assertEquals(morphLerp(1f,0f,Motion.Easing.transform(16f/Motion.DRILL)),stalled[3],0.001f)
  // Smooth frames play the close in its own duration, one frame after the wait.
  assertEquals(Motion.DRILL/16+3,smooth.indexOfFirst{it==0f})
 }

 @Test fun aFrameNeverPlaysMoreThanTheCap(){
  assertEquals(16L,toolsPlayed(0L,16L))
  assertEquals(TOOLS_FRAME_CAP_NS+10,toolsPlayed(10L,10*TOOLS_FRAME_CAP_NS))
 }

 @Test fun reducedMotionSnapsTheRowWithoutWaitingForAnAnimationFrame()=kotlinx.coroutines.runBlocking{
  val shift=androidx.compose.animation.core.Animatable(0f)
  shift.slideRowTools(ROW_TOOLS_SHIFT.value,reduced=true)
  assertEquals(ROW_TOOLS_SHIFT.value,shift.value)
  shift.slideRowTools(0f,reduced=true)
  assertEquals(0f,shift.value)
 }
}
