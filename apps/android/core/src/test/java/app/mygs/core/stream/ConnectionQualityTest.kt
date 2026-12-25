package app.mygs.core.stream

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ConnectionQualityTest {
 @Test fun poor_at_two_percent(){
  assertEquals(Quality.POOR,quality(2.0,null))
  assertEquals(Quality.FAIR,quality(1.99,null))
  assertEquals(Quality.POOR,quality(null,80.0))
 }
 @Test fun fair_at_forty_ms(){
  assertEquals(Quality.FAIR,quality(null,40.0))
  assertEquals(Quality.GOOD,quality(null,39.9))
  assertEquals(Quality.FAIR,quality(0.3,10.0))
  assertEquals(Quality.GOOD,quality(0.29,10.0))
 }
 @Test fun notice_words_for_weak_and_poor_only(){
  assertNull(Quality.GOOD.notice)
  assertEquals("Weak connection",Quality.FAIR.notice)
  assertEquals("Poor connection",Quality.POOR.notice)
 }
 @Test fun unknown_is_good(){
  assertEquals(Quality.GOOD,quality(null,null))
  assertNull(lossPct(null))
  assertNull(lossPct(PerfSample()))
 }
 @Test fun loss_is_the_share_of_frames_dropped_this_second(){
  assertEquals(2.0,lossPct(PerfSample(fps=98,dropped=2))!!,1e-9)
  assertEquals(0.0,lossPct(PerfSample(fps=60))!!,1e-9)
 }
 @Test fun one_dropped_frame_is_not_loss(){
  // 1 of 50 would be 1.96%: a single frame is below the floor.
  assertEquals(0.0,lossPct(PerfSample(fps=49,dropped=1))!!,1e-9)
  assertEquals(Quality.GOOD,quality(lossPct(PerfSample(fps=49,dropped=1)),null))
 }
 @Test fun a_worse_level_shows_at_once_and_holds(){
  val h=QualityHold()
  assertEquals(Quality.GOOD,h.feed(Quality.GOOD,0))
  assertEquals(Quality.POOR,h.feed(Quality.POOR,1000))
  // Three better samples, but inside 3 s of the change: still POOR.
  assertEquals(Quality.POOR,h.feed(Quality.GOOD,1500))
  assertEquals(Quality.POOR,h.feed(Quality.GOOD,2000))
  assertEquals(Quality.POOR,h.feed(Quality.GOOD,3500))
  // 3 s passed and three in a row were better.
  assertEquals(Quality.GOOD,h.feed(Quality.GOOD,4000))
 }
 @Test fun dropping_back_needs_three_better_samples_in_a_row(){
  val h=QualityHold()
  h.feed(Quality.FAIR,0)
  assertEquals(Quality.FAIR,h.feed(Quality.GOOD,4000))
  assertEquals(Quality.FAIR,h.feed(Quality.GOOD,5000))
  // A sample as bad as shown starts the count again.
  assertEquals(Quality.FAIR,h.feed(Quality.FAIR,6000))
  assertEquals(Quality.FAIR,h.feed(Quality.GOOD,7000))
  assertEquals(Quality.FAIR,h.feed(Quality.GOOD,8000))
  assertEquals(Quality.GOOD,h.feed(Quality.GOOD,9000))
  // Worse again shows at once.
  assertEquals(Quality.POOR,h.feed(Quality.POOR,10000))
 }
 @Test fun the_phone_figure_reads_battery_then_temperature(){
  assertEquals(PerfItem(Kind.PHONE,"PHONE","82% 34°C"),phoneItem(82,34.2))
  assertEquals(Level.WARN,phoneItem(15,30.0)?.level)
  assertEquals(Level.BAD,phoneItem(80,45.0)?.level)
  assertNull(phoneItem(null,null))
 }
}
