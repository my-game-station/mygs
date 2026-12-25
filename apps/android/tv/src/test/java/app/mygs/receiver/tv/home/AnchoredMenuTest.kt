package app.mygs.receiver.tv

import androidx.compose.ui.geometry.Rect
import org.junit.Assert.assertEquals
import org.junit.Test

class AnchoredMenuTest {
 @Test fun liftGrowsAboutTheCentre(){
  val r=Rect(100f,200f,300f,300f).lifted(1.1f)
  assertEquals(90f,r.left,0.01f);assertEquals(195f,r.top,0.01f);assertEquals(310f,r.right,0.01f);assertEquals(305f,r.bottom,0.01f)
 }
 @Test fun heightCountsInsetsOptionsAndGaps(){
  assertEquals(16f+4*48f+3*4f,menuHeight(4,48f,4f,8f),0f)
  assertEquals(16f+48f,menuHeight(1,48f,4f,8f),0f)
 }
 @Test fun centredOnTheLiftedTileWhereThereIsRoom(){
  val p=placeMenu(Rect(100f,400f,400f,600f),300f,220f,1920f,1080f,28f)
  assertEquals(MenuSide.RIGHT,p.side);assertEquals(428f,p.x,0f);assertEquals(390f,p.y,0f);assertEquals(0.5f,p.originY,0.001f)
 }
 @Test fun heldInsideTheScreenAndGrowsFromTheTile(){
  val top=placeMenu(Rect(1500f,10f,1800f,110f),300f,400f,1920f,1080f,28f)
  assertEquals(MenuSide.LEFT,top.side);assertEquals(1172f,top.x,0f);assertEquals(28f,top.y,0f);assertEquals(0.08f,top.originY,0.001f)
  val bottom=placeMenu(Rect(100f,950f,400f,1050f),300f,400f,1920f,1080f,28f)
  assertEquals(652f,bottom.y,0f);assertEquals(0.87f,bottom.originY,0.001f)
 }
 @Test fun neverAboveTheTop(){
  // A tool just under the tab bar: its menu starts below the bar, not centred over it.
  val p=placeMenu(Rect(100f,300f,300f,370f),300f,544f,1920f,1080f,28f,168f)
  assertEquals(168f,p.y,0f);assertEquals((335f-168f)/544f,p.originY,0.001f)
 }
 @Test fun aCardStaysAtItsFocusLiftAToolOrReducedMotionDoesNotLift(){
  assertEquals(FocusLook.TILE.scale,heldScale(FocusLook.TILE,false),0f)
  assertEquals(1f,heldScale(FocusLook.TILE,true),0f)
  assertEquals(1f,heldScale(FocusLook.PLAIN,false),0f)
  assertEquals(1f,heldScale(FocusLook.ROW,false),0f)
 }
 /** The press that opened the menu by a hold keeps repeating and is released in the menu: none of it picks a choice. */
 @Test fun theOpeningPressNeverPicksAChoice(){
  val g=MenuKeyGate()
  for(r in 5..30)assertEquals(false,g.pass(true,r))
  assertEquals(false,g.pass(false,0))
  // A new press in the menu picks.
  assertEquals(true,g.pass(true,0));assertEquals(false,g.pass(true,1));assertEquals(true,g.pass(false,0))
  // Its release is read once.
  assertEquals(false,g.pass(false,0))
 }
}
