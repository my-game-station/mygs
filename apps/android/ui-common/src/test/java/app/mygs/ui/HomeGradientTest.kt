package app.mygs.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class HomeGradientTest {
 private fun luminance(argb:Int):Double{
  fun ch(v:Int)=(v/255.0).let{if(it<=0.03928)it/12.92 else Math.pow((it+0.055)/1.055,2.4)}
  return 0.2126*ch(argb shr 16 and 255)+0.7152*ch(argb shr 8 and 255)+0.0722*ch(argb and 255)
 }
 /** White text keeps at least 4:1 contrast over [argb] at full strength. */
 private fun gradientInkSafe(argb:Int)=1.05/(luminance(argb)+0.05)>=4.0
 @Test fun theGradientIsDarkEnoughForWhiteText(){
  assertTrue(gradientInkSafe(HOME_GROUND))
  HOME_BLOBS.forEach{assertTrue(Integer.toHexString(it.color),gradientInkSafe(it.color))}
  assertTrue(HOME_BLOBS.size>=4)
  // Each field fades to nothing at its edge, so no rim shows; strongest at its centre.
  assertEquals(0f,BLOB_FALLOFF.last(),0f);assertTrue(BLOB_FALLOFF.toList().zipWithNext().all{(a,b)->b<=a})
 }
 @Test fun theGrainIsFaintAndTheSameEveryTime(){
  val g=grainPixels()
  assertEquals(GRAIN_SIZE*GRAIN_SIZE,g.size)
  assertTrue(g.all{(it ushr 24)<=GRAIN_ALPHA})
  assertEquals(g.toList(),grainPixels().toList())
  assertTrue(g.toSet().size>8)
 }
}
