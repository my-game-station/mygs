package app.mygs.receiver
import app.mygs.receiver.TrackpadGesture.Companion.CANCEL
import app.mygs.receiver.TrackpadGesture.Companion.DOWN
import app.mygs.receiver.TrackpadGesture.Companion.MOVE
import app.mygs.receiver.TrackpadGesture.Companion.POINTER_DOWN
import app.mygs.receiver.TrackpadGesture.Companion.POINTER_UP
import app.mygs.receiver.TrackpadGesture.Companion.UP
import org.junit.Assert.*
import org.junit.Test

/** Recorded pointer sequences: each step is a MotionEvent's action, its index, the time and every finger's id and place. */
class TrackpadGestureTest {
 private class F(val id:Int,val x:Float,val y:Float)
 private fun TrackpadGesture.play(action:Int,at:Long,vararg f:F,index:Int=f.size-1)=touch(action,index,IntArray(f.size){f[it].id},FloatArray(f.size){f[it].x},FloatArray(f.size){f[it].y},at)

 @Test fun tapIsVisibleAcrossInputTicksAndExpires(){
  val t=TrackpadGesture();t.play(DOWN,100,F(0,10f,10f));t.play(UP,150,F(0,10f,10f))
  assertEquals(1,t.buttons(160));assertEquals(1,t.buttons(210));assertEquals(0,t.buttons(230))
 }
 @Test fun oneFingerMovesWithoutClickAndCancelReleases(){
  val t=TrackpadGesture();t.play(DOWN,100,F(0,10f,10f));t.play(MOVE,120,F(0,30f,15f))
  assertArrayEquals(floatArrayOf(20f,5f),t.takeMove(),0f);t.play(UP,200,F(0,30f,15f));assertEquals(0,t.buttons(210))
  t.play(DOWN,300,F(0,1f,1f));t.play(UP,310,F(0,1f,1f));t.cancel();assertEquals(0,t.buttons(320))
 }
 @Test fun sensitivityScalesTheMotion(){
  val t=TrackpadGesture().apply{sensitivity=2f};t.play(DOWN,0,F(0,0f,0f));t.play(MOVE,10,F(0,3f,-4f))
  assertArrayEquals(floatArrayOf(6f,-8f),t.takeMove(),0f)
 }
 @Test fun aSlowTapDoesNotClick(){
  val t=TrackpadGesture();t.play(DOWN,0,F(0,0f,0f));t.play(UP,300,F(0,0f,0f));assertEquals(0,t.buttons(310))
 }
 @Test fun aStillHoldThenDragHoldsTheLeftButtonUntilLift(){
  val t=TrackpadGesture();t.play(DOWN,0,F(0,50f,50f))
  assertEquals(0,t.buttons(200));assertEquals(1,t.buttons(460))
  t.play(MOVE,500,F(0,90f,50f));assertArrayEquals(floatArrayOf(40f,0f),t.takeMove(),0f);assertEquals(1,t.buttons(510))
  t.play(UP,600,F(0,90f,50f));assertEquals(0,t.buttons(610))
 }
 @Test fun aMovedFingerNeverStartsADrag(){
  val t=TrackpadGesture();t.play(DOWN,0,F(0,0f,0f));t.play(MOVE,50,F(0,30f,0f));assertEquals(0,t.buttons(900))
 }
 @Test fun twoFingerTapRightClicks(){
  val t=TrackpadGesture();t.play(DOWN,0,F(0,100f,100f));t.play(POINTER_DOWN,30,F(0,100f,100f),F(1,200f,100f))
  t.play(POINTER_UP,120,F(0,100f,100f),F(1,200f,100f),index=1);t.play(UP,140,F(0,100f,100f))
  assertEquals(2,t.buttons(150));assertEquals(0,t.buttons(230));assertArrayEquals(floatArrayOf(0f,0f),t.takeMove(),0f)
 }
 @Test fun twoFingersScrollInFineUnitsAndTheLeftoverFingerMovesNothing(){
  val t=TrackpadGesture();t.play(DOWN,0,F(0,100f,100f));t.play(POINTER_DOWN,20,F(0,100f,100f),F(1,200f,100f))
  // Both fingers down 30 px: content follows, the wheel scrolls up 60 units (half a notch); then left 15 px scrolls right.
  t.play(MOVE,40,F(0,100f,130f),F(1,200f,130f));assertArrayEquals(floatArrayOf(0f,60f),t.takeScroll(),0f)
  t.play(MOVE,60,F(0,85f,130f),F(1,185f,130f));assertArrayEquals(floatArrayOf(30f,0f),t.takeScroll(),0f)
  t.play(POINTER_UP,80,F(0,85f,130f),F(1,185f,130f),index=1);t.play(MOVE,90,F(0,40f,90f))
  assertArrayEquals(floatArrayOf(0f,0f),t.takeMove(),0f);assertArrayEquals(floatArrayOf(0f,0f),t.takeScroll(),0f)
  t.play(UP,100,F(0,40f,90f));assertEquals(0,t.buttons(110))
 }
 @Test fun spreadingFingersPinchInsteadOfScrolling(){
  val t=TrackpadGesture();t.play(DOWN,0,F(0,100f,100f));t.play(POINTER_DOWN,10,F(0,100f,100f),F(1,200f,100f))
  t.play(MOVE,30,F(0,70f,100f),F(1,230f,100f))
  t.play(MOVE,50,F(0,50f,100f),F(1,250f,100f))
  assertArrayEquals(floatArrayOf(0f,0f),t.takeScroll(),0f)
  val p=t.takePinch()!!;assertEquals(2f,p[0],1e-4f);assertEquals(150f,p[1],0f);assertEquals(100f,p[2],0f)
  assertNull(t.takePinch())
 }
 @Test fun threeFingerTapAsksForTheKeyboardOnce(){
  val t=TrackpadGesture();t.play(DOWN,0,F(0,100f,100f));t.play(POINTER_DOWN,10,F(0,100f,100f),F(1,200f,100f));t.play(POINTER_DOWN,20,F(0,100f,100f),F(1,200f,100f),F(2,300f,100f))
  t.play(POINTER_UP,150,F(0,100f,100f),F(1,200f,100f),F(2,300f,100f),index=2);t.play(POINTER_UP,160,F(0,100f,100f),F(1,200f,100f),index=1);t.play(UP,170,F(0,100f,100f))
  assertTrue(t.takeKeyboard());assertFalse(t.takeKeyboard());assertEquals(0,t.buttons(175))
 }
 @Test fun aCancelledThreeFingerTapAsksForNothing(){
  val t=TrackpadGesture();t.play(DOWN,0,F(0,100f,100f));t.play(POINTER_DOWN,10,F(0,100f,100f),F(1,200f,100f));t.play(POINTER_DOWN,20,F(0,100f,100f),F(1,200f,100f),F(2,300f,100f))
  t.play(CANCEL,30,F(0,100f,100f));assertFalse(t.takeKeyboard())
 }
 @Test fun directModePointsUnderTheFingerAndDragsWithTheLeftButton(){
  val t=TrackpadGesture().apply{direct=true};t.play(DOWN,0,F(0,40f,60f))
  assertArrayEquals(floatArrayOf(40f,60f),t.point,0f);assertEquals(0,t.buttons(10))
  t.play(MOVE,30,F(0,80f,60f));assertArrayEquals(floatArrayOf(80f,60f),t.point,0f);assertEquals(1,t.buttons(40))
  assertArrayEquals(floatArrayOf(0f,0f),t.takeMove(),0f)
  t.play(UP,60,F(0,80f,60f));assertEquals(0,t.buttons(70))
  t.play(DOWN,100,F(0,10f,10f));t.play(UP,150,F(0,10f,10f));assertEquals(1,t.buttons(160));assertArrayEquals(floatArrayOf(10f,10f),t.point,0f)
 }
}
