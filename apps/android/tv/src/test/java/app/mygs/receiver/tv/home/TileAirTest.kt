package app.mygs.receiver.tv

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.ui.LIFT_SHADOW_BLUR
import app.mygs.ui.liftReach
import app.mygs.ui.liftShadowSpread
import app.mygs.ui.liftShadowSpreadX
import app.mygs.receiver.BuildConfig

class TileAirTest {
 private val launcher=BuildConfig.LAUNCHER
 /** The air between a card lifted to [scale] and its resting neighbour [gap] away. */
 private fun liftAir(width:androidx.compose.ui.unit.Dp,scale:Float,gap:androidx.compose.ui.unit.Dp)=gap-liftReach(width,scale)

 @Test fun liftReachIsHalfTheGrowth(){
  assertEquals(17.6f,liftReach(176.dp,1.2f).value,1e-3f)
  assertEquals(14f,liftAir(176.dp,1.2f,31.6.dp).value,1e-3f)
 }
 @Test fun aLiftedTileKeepsAirToItsNeighbours(){
  if(!launcher)return assertEquals(16f,HOME_TILE_GAP.value,1e-6f)
  // About 1.5 to 2 times the old 16 dp gap.
  assertTrue(HOME_TILE_GAP.value in 24f..32f)
  for(w in listOf(BANNER_W,INPUT_W)){
   val air=liftAir(w,FocusLook.TILE.scale,HOME_TILE_GAP).value
   assertTrue("air $air dp beside a $w tile",air in 12f..16f)
  }
 }
 @Test fun theFirstTileRestsALiftInOnlyWhenItLifts(){
  for(w in listOf(BANNER_W,INPUT_W)){
   // Reduce motion: no lift, so the first tile stays under the row's title.
   assertEquals(0f,rowLift(w,reduced=true).value,1e-6f)
   assertEquals(if(launcher)liftReach(w,FocusLook.TILE.scale).value else 0f,rowLift(w,reduced=false).value,1e-6f)
  }
 }
 @Test fun theShadowFadesBeforeTheNeighbour(){
  // From the lifted card's side to the neighbour: the shadow's inset under the card plus the air, at least 1.3 sigma
  // of its blur (all at the lift's scale), so under a tenth of its alpha reaches the neighbour's near edge.
  if(!launcher)return
  val s=FocusLook.TILE.scale
  val sigma=(0.577f*LIFT_SHADOW_BLUR.value+0.5f)*s
  for(w in listOf(BANNER_W,INPUT_W)){
   val inset=(1f-liftShadowSpreadX(1f))*w.value/2f*s
   val clear=inset+liftAir(w,s,HOME_TILE_GAP).value
   assertTrue("clear $clear dp beside a $w tile",clear>=1.3f*sigma)
  }
  // It spreads down, not sideways.
  assertTrue(liftShadowSpreadX(1f)<liftShadowSpread(1f))
  assertTrue(liftShadowSpreadX(1f)<liftShadowSpreadX(0f))
 }
}
