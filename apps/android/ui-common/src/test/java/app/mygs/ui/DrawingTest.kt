package app.mygs.ui

import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DrawingTest {
 /** The box stays empty while a logo loads; the name shows only with no logo or when none could be loaded. */
 @Test fun a_title_box_shows_the_name_only_without_a_logo(){
  assertFalse(titleIsName(hasLogo=true,pending=true))
  assertTrue(titleIsName(hasLogo=true,pending=false))
  assertTrue(titleIsName(hasLogo=false,pending=false))
 }

 private class Picture(override val width:Int,override val height:Int):androidx.compose.ui.graphics.ImageBitmap{
  override val colorSpace get()=androidx.compose.ui.graphics.colorspace.ColorSpaces.Srgb
  override val hasAlpha get()=true
  override val config get()=androidx.compose.ui.graphics.ImageBitmapConfig.Argb8888
  override fun readPixels(buffer:IntArray,startX:Int,startY:Int,width:Int,height:Int,bufferOffset:Int,stride:Int){}
  override fun prepareToDraw(){}
 }
 /** A baked logo takes the place and size the plain one has: its halo's margin lies outside the box, scaled with it. */
 @Test fun a_baked_logos_margin_lies_outside_its_box(){
  val baked=Logo(Picture(640+96,200+96),48);val plain=Logo(Picture(640,200),0)
  assertEquals(640,baked.width);assertEquals(200,baked.height)
  val box=IntSize(320,120);val start={size:IntSize->IntOffset(0,(box.height-size.height)/2)}
  assertEquals(IntOffset(0,10) to IntSize(320,100),logoPlace(plain,box,start))
  assertEquals(IntOffset(-24,-14) to IntSize(368,148),logoPlace(baked,box,start))
 }

 /** The backdrop's crop matches ContentScale.Crop with the picture centred. */
 @Test fun a_backdrop_is_cropped_to_fill_and_centred(){
  // A 16:9 picture on a 4:3 box: full height, the middle three quarters of the width.
  assertEquals(IntOffset(120,0) to IntSize(720,540),cropSource(960,540,1440f,1080f))
  // A 16:9 picture on a taller-than-wide phone screen: full height, a centred slice.
  assertEquals(IntOffset(328,0) to IntSize(304,540),cropSource(960,540,1080f,1920f))
  // The same shape: all of it.
  assertEquals(IntOffset(0,0) to IntSize(960,540),cropSource(960,540,1920f,1080f))
  // A wide box on a tall picture: full width, the middle rows.
  assertEquals(IntOffset(0,90) to IntSize(400,225),cropSource(400,405,1920f,1080f))
 }
 /** A change during a fade keeps every picture still showing at its own alpha; only fully faded ones drop. */
 @Test fun a_backdrop_change_during_a_fade_keeps_the_outgoing_pictures(){
  val alpha=mapOf("a" to 0.6f,"b" to 0.4f,"c" to 0f,"d" to 0.2f)
  val faded={k:String->alpha.getValue(k)<=0f}
  // B arrives while A fades out: A stays under it, still fading.
  assertEquals(listOf("a","b"),fadeLayers(listOf("a"),"b",faded=faded))
  // A load finishes while A was fading toward nothing: A stays, the new picture goes on top.
  assertEquals(listOf("a","d"),fadeLayers(listOf("a"),"d",faded=faded))
  // Back to a picture still fading out: the same layer moves on top, no copy, nothing cut.
  assertEquals(listOf("b","a"),fadeLayers(listOf("a","b"),"a",faded=faded))
  // Fading to nothing keeps the outgoing ones; a fully faded one drops.
  assertEquals(listOf("a","b"),fadeLayers(listOf("c","a","b"),null,faded=faded))
  // At most two drawn, the one coming in over the one going out: the older, fainter ones drop first.
  assertEquals(listOf("b","new"),fadeLayers(listOf("d","a","b"),"new",faded={false}))
  assertEquals(2,FADE_LAYERS)
 }
}
