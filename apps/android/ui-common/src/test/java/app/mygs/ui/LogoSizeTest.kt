package app.mygs.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class LogoSizeTest {
 @Test fun logos_of_any_shape_get_the_same_area(){
  val wide=logoSize(4f,10000f,1000f,1000f);val square=logoSize(1f,10000f,1000f,1000f)
  assertEquals(200f,wide.width,0.01f);assertEquals(50f,wide.height,0.01f)
  assertEquals(100f,square.width,0.01f);assertEquals(100f,square.height,0.01f)
 }

 @Test fun a_logo_too_tall_or_too_wide_for_its_box_shrinks_as_a_whole(){
  val tall=logoSize(1f,10000f,1000f,80f)
  assertEquals(80f,tall.width,0.01f);assertEquals(80f,tall.height,0.01f)
  val wide=logoSize(16f,10000f,300f,1000f)
  assertEquals(300f,wide.width,0.01f);assertEquals(18.75f,wide.height,0.01f)
 }

 /** The box's whole area is the plain fit: what TitleArt draws without balancing. */
 @Test fun the_boxs_area_fits_the_logo(){
  val fit=logoSize(2f,380f*72f,380f,72f)
  assertEquals(144f,fit.width,0.01f);assertEquals(72f,fit.height,0.01f)
 }
}
