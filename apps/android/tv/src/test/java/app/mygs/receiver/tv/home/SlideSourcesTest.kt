package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SlideSourcesTest {
 @Test fun turnOffCountsDownTheLastTenSeconds(){
  val hour=3_600_000L
  assertNull(turnOffIn(0,0))
  assertNull(turnOffIn(hour,0))
  assertNull(turnOffIn(hour-10_001,hour))
  assertEquals(10,turnOffIn(hour-10_000,hour))
  assertEquals(1,turnOffIn(hour-1,hour))
  assertEquals(0,turnOffIn(hour,hour))
  assertEquals(0,turnOffIn(hour+5_000,hour))
 }
 @Test fun anAdminRightThatNothingUsesIsGivenBackButNotWhileItIsAskedFor(){
  assertTrue(standbyUnused(admin=true,turnOffAfter="off",asking=false))
  assertFalse("granted, its choice not saved yet",standbyUnused(admin=true,turnOffAfter="off",asking=true))
  assertFalse("in use",standbyUnused(admin=true,turnOffAfter="1h",asking=false))
  assertFalse("not an admin",standbyUnused(admin=false,turnOffAfter="off",asking=false))
 }
 @Test fun sampleKeepsAtLeastTheDrawnWidth(){
  assertEquals(1,sampleFor(960,960));assertEquals(2,sampleFor(1920,960));assertEquals(2,sampleFor(3000,960));assertEquals(4,sampleFor(3840,960))
 }
 @Test fun aTallNarrowPictureIsShrunkToTheSamePixelBudget(){
  // 2000x100000 at 960 wide would be 192 million pixels at sample 2: shrunk until within 960 squared.
  val s=sampleFor(2000,960,100_000)
  assert((2000/s).toLong()*(100_000/s)<=960L*960){s}
  assertEquals(2,sampleFor(1920,960,1080))
 }
 @Test fun edgeScrollKeepsAMargin(){
  assertEquals(0f,edgeScroll(50f,40f,500f,30f),0f)
  assertEquals(-20f,edgeScroll(10f,40f,500f,30f),0f)
  assertEquals(30f,edgeScroll(460f,40f,500f,30f),0f)
  // An item taller than the room left by the margins is centred, not pushed back and forth.
  assertEquals(0f,edgeScroll(0f,500f,500f,30f),0f)
 }
}
