package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SlidesTest {
 /** The bytes one slide decoded for [width] takes (4 per pixel, in graphics memory as a hardware bitmap). */
 private fun slideBytes(w:Int,h:Int,width:Int)=slideSize(w,h,width).let{(a,b)->a.toLong()*b*4}

 @Test fun eachPassShowsEverySlideOnceShuffledAndStable(){
  for(seed in listOf(1L,42L,-7L))for(pass in 0L..50L){
   val o=slideOrder(9,pass,seed)
   assertEquals((0 until 9).toList(),o.sorted())
   assertEquals(o.toList(),slideOrder(9,pass,seed).toList())
  }
  // Shuffled: not every pass is in sorted order.
  assertTrue((0L..20L).any{slideOrder(9,it,3L).toList()!=(0 until 9).toList()})
 }

 @Test fun noSlideShowsTwiceInARowAcrossAReshuffle(){
  for(count in 1..6)for(seed in 0L..30L){
   val shown=(0L until count*40L).map{slideAt(it*SLIDE_MS,count,seed)}
   assertTrue(shown.all{it in 0 until count})
   if(count>1)shown.zipWithNext().forEach{(a,b)->assertNotEquals("count $count seed $seed",a,b)}
  }
 }

 @Test fun slidesTurnEveryIntervalAndNoneWithoutSlides(){
  assertEquals(slideAt(0,5,9L),slideAt(SLIDE_MS-1,5,9L))
  assertEquals(slideOrder(5,0,9L)[1],slideAt(SLIDE_MS,5,9L))
  assertEquals(slideOrder(5,1,9L)[0],slideAt(SLIDE_MS*5,5,9L))
  assertEquals(-1,slideAt(SLIDE_MS,0,9L));assertEquals(0,slideAt(SLIDE_MS*7,1,9L))
 }

 @Test fun slidesDecodeAtTheAppWidthWithinMemory(){
  // The app's surface, not the panel's mode: a 1080p UI gets 1920 on any TV; a 4K UI only with the memory for it.
  assertEquals(1920,slideWidth(1920,2L shl 30))
  assertEquals(1920,slideWidth(1920,4L shl 30))
  assertEquals(1920,slideWidth(3840,2L shl 30))
  assertEquals(3840,slideWidth(3840,4L shl 30))
  // A 4K photo on the 1080p TV: 1920x1080, 8.3 MB; the shown and next slide together stay under 17 MB.
  assertEquals(1920 to 1080,slideSize(3840,2160,1920))
  assertEquals(8_294_400L,slideBytes(3840,2160,1920))
  assertTrue(2*slideBytes(3840,2160,1920)<17L*1024*1024)
  // Never enlarged; a very tall picture is held to one screen's pixels.
  assertEquals(1280 to 720,slideSize(1280,720,1920))
  assertTrue(slideBytes(1000,20_000,1920)<=1920L*1080*4)
  // The widest case, a roomy 4K TV: 33 MB per slide.
  assertEquals(33_177_600L,slideBytes(3840,2160,3840))
 }
}
