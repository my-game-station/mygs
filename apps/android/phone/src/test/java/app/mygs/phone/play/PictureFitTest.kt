package app.mygs.phone.play

import org.junit.Assert.*
import org.junit.Test

class PictureFitTest {
 @Test fun fit_fill_stretch() {
  // 16:9 video in a 20:9 phone view.
  assertEquals(Size(1920,1080),fit(2400,1080,1920,1080,"fit"))
  assertEquals(Size(2400,1350),fit(2400,1080,1920,1080,"fill"))
  assertEquals(Size(2400,1080),fit(2400,1080,1920,1080,"stretch"))
  // Fit rounds inward and Fill outward.
  assertEquals(Size(1001,563),fit(1001,1000,1920,1080,"fit"))
  assertEquals(Size(1778,1000),fit(1001,1000,1920,1080,"fill"))
 }
 @Test fun nothing_to_size_is_null() {
  assertNull(fit(0,1080,1920,1080,"fit"))
  assertNull(fit(2400,1080,1920,0,"fill"))
 }
 @Test fun pinch_zooms_about_the_fingers_and_keeps_the_picture_over_the_view(){
  val pic=Size(1920,1080)
  // Twice the size about the view's centre: nothing moves.
  val z=Zoom().pinched(2f,1200f,540f,0f,0f,pic,2400,1080)
  assertEquals(Zoom(2f,0f,0f),z)
  // About a point right of centre: that point stays under the fingers.
  val r=Zoom().pinched(2f,1500f,540f,0f,0f,pic,2400,1080)
  assertEquals(-300f,r.x,0f)
  // A pan can not pull the edge in: 3840 wide in 2400 leaves 720 px each way.
  assertEquals(720f,z.pinched(1f,0f,0f,5000f,0f,pic,2400,1080).x,0f)
  // Never smaller than the fit, never past four times; back at the fit the picture recentres.
  assertEquals(Zoom(),z.pinched(0.1f,0f,0f,0f,0f,pic,2400,1080))
  assertEquals(4f,z.pinched(10f,1200f,540f,0f,0f,pic,2400,1080).scale,0f)
  assertEquals(z,z.pinched(Float.NaN,0f,0f,0f,0f,pic,2400,1080))
 }
 @Test fun a_touch_points_at_its_place_on_the_zoomed_picture(){
  val pic=Size(1920,1080)
  // Fit in a 2400 x 1080 view: bars of 240 px each side.
  assertArrayEquals(floatArrayOf(0.5f,0.5f),pointAt(1200f,540f,2400,1080,pic,Zoom()),1e-6f)
  assertArrayEquals(floatArrayOf(0f,0f),pointAt(100f,0f,2400,1080,pic,Zoom()),1e-6f)
  assertArrayEquals(floatArrayOf(1f,0.25f),pointAt(2300f,270f,2400,1080,pic,Zoom()),1e-6f)
  // Zoomed twice and moved right 300 px: the view's centre shows a point left of the picture's centre.
  assertArrayEquals(floatArrayOf(0.5f-300f/3840f,0.5f),pointAt(1200f,540f,2400,1080,pic,Zoom(2f,300f,0f)),1e-6f)
 }
 @Test fun a_joined_phone_at_20_by_9_shows_a_16_by_9_lead_with_bars(){
  // Fill or Stretch in Settings: a joined screen still fits, so nothing is cropped or stretched.
  for(saved in listOf("fit","fill","stretch"))assertEquals(Size(1920,1080),fit(2400,1080,1920,1080,pictureFitFor(saved,joined=true)))
  assertEquals(Size(2400,1080),fit(2400,1080,1920,1080,pictureFitFor("stretch",joined=false)))
 }
}
