package app.mygs.receiver.tv

import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.ui.LIFT_GLOW_ALPHA
import app.mygs.ui.LIFT_GLOW_SPREAD
import app.mygs.ui.LIFT_SHADOW_ALPHA
import app.mygs.ui.LIFT_SPREAD_FULL
import app.mygs.ui.LIFT_SPREAD_REST
import app.mygs.ui.liftGlowAlpha
import app.mygs.ui.liftGlowSpread
import app.mygs.ui.liftShadowAlpha
import app.mygs.ui.liftShadowDrop
import app.mygs.ui.liftShadowSpread
import app.mygs.ui.shadowPad
import app.mygs.receiver.BuildConfig

class FocusLookTest {
 @Test fun autoIsTileAtCardRadiusAndRowOtherwise(){
  assertEquals(FocusLook.TILE,resolveLook(FocusLook.AUTO,plain=false,cardRadius=true))
  assertEquals(FocusLook.ROW,resolveLook(FocusLook.AUTO,plain=false,cardRadius=false))
 }
 @Test fun explicitKindWinsAndPlainFlagIsPlain(){
  assertEquals(FocusLook.COVER,resolveLook(FocusLook.COVER,plain=false,cardRadius=false))
  assertEquals(FocusLook.PLAIN,resolveLook(FocusLook.TILE,plain=true,cardRadius=true))
 }
 @Test fun launcherLiftIsAbsolutePerKind(){
  // The caller's grow no longer multiplies the lift: a tile is 1.2 whether it asks for 0.04 or 0.06.
  assertEquals(1.2f,focusScale(FocusLook.TILE,0.04f,launcher=true),1e-6f)
  assertEquals(1.2f,focusScale(FocusLook.TILE,0.06f,launcher=true),1e-6f)
  assertEquals(1.24f,focusScale(FocusLook.COVER,0.2f,launcher=true),1e-6f)
  assertEquals(1.12f,focusScale(FocusLook.SMALL,0f,launcher=true),1e-6f)
 }
 @Test fun heldKeyRepeatsAreFastAndPausedPressesAreNot(){
  assertTrue(isFastMove(50))
  assertTrue(isFastMove(0))
  assertFalse(isFastMove(FAST_MOVE_MS))
  assertFalse(isFastMove(400))
  // The first press ever (lastMoveAt 0) is a huge gap, and a clock that went back is not a repeat.
  assertFalse(isFastMove(-5))
 }
 @Test fun slowerMotionIsLauncherOnly(){
  val l=BuildConfig.LAUNCHER
  assertEquals(listOf(if(l)160 else 120,if(l)220 else 120,if(l)300 else 220,if(l)340 else 260),listOf(Motion.MICRO,Motion.FOCUS,Motion.PEER,Motion.DRILL))
 }
 @Test fun shadowBitmapCoversTheBlurSpread(){
  assertEquals(0,shadowPad(0f))
  assertEquals(58,shadowPad(32f))
  assertTrue(shadowPad(32f)>=(3*(0.577f*32f+0.5f)).toInt())
 }
 @Test fun launcherRowsBarelyScale(){
  assertEquals(1.02f,focusScale(FocusLook.ROW,0.02f,launcher=true),1e-6f)
  assertEquals(1f+ROW_GROW_MAX,focusScale(FocusLook.ROW,0.08f,launcher=true),1e-6f)
 }
 @Test fun mygsTvKeepsTheCallersGrow(){
  assertEquals(1.04f,focusScale(FocusLook.TILE,0.04f,launcher=false),1e-6f)
  assertEquals(1.08f,focusScale(FocusLook.ROW,0.08f,launcher=false),1e-6f)
 }
 @Test fun plainKeepsTheBarScale()=assertEquals(1.128f,focusScale(FocusLook.PLAIN,0.08f,launcher=true),1e-6f)

 @Test fun windowButtonWordsAreReadableOnEachFill(){
  fun contrast(a:androidx.compose.ui.graphics.Color,b:androidx.compose.ui.graphics.Color):Float{
   val (hi,lo)=listOf(a.luminance(),b.luminance()).sortedDescending();return (hi+0.05f)/(lo+0.05f)
  }
  for(danger in listOf(false,true)){
   val strong=if(danger)Tv.DangerFill else Tv.Accent
   assertTrue(contrast(windowInk(danger,focused=true),strong)>=4.5f)
   assertTrue(contrast(windowInk(danger,focused=false),Tv.Raised)>=4.5f)
  }
  // Without the fill only its red words tell the dangerous answer.
  assertEquals(Tv.Danger,windowInk(danger=true,focused=false))
 }
 @Test fun rowToolsMoveWithoutWrap(){
  assertEquals(1,rowToolStep(3,0,down=true))
  assertEquals(2,rowToolStep(3,1,down=true))
  assertNull(rowToolStep(3,2,down=true))
  assertNull(rowToolStep(3,0,down=false))
  assertEquals(0,rowToolStep(3,1,down=false))
 }
 @Test fun liftShadowSpreadsAndDropsWithProgress(){
  assertEquals(LIFT_SPREAD_REST,liftShadowSpread(0f),1e-6f)
  assertEquals(LIFT_SPREAD_FULL,liftShadowSpread(1f),1e-6f)
  assertTrue(liftShadowSpread(0.5f) in LIFT_SPREAD_REST..LIFT_SPREAD_FULL)
  assertEquals(0f,liftShadowDrop(0f,60f),1e-6f)
  assertEquals(30f,liftShadowDrop(0.5f,60f),1e-6f)
  assertEquals(60f,liftShadowDrop(3f,60f),1e-6f)
  assertEquals(0f,liftShadowAlpha(0f),1e-6f)
  assertEquals(LIFT_SHADOW_ALPHA,liftShadowAlpha(1f),1e-6f)
 }
 @Test fun glowFadesInLateAndStaysSoft(){
  assertEquals(0f,liftGlowAlpha(0f),1e-6f)
  assertEquals(LIFT_GLOW_ALPHA,liftGlowAlpha(1f),1e-6f)
  assertTrue(liftGlowAlpha(0.5f)<LIFT_GLOW_ALPHA*0.5f)
  // Visible on the TV, still a halo and not a light.
  assertTrue(LIFT_GLOW_ALPHA in 0.4f..0.6f)
  assertEquals(1f,liftGlowSpread(0f),1e-6f)
  assertEquals(LIFT_GLOW_SPREAD,liftGlowSpread(1f),1e-6f)
 }
}
