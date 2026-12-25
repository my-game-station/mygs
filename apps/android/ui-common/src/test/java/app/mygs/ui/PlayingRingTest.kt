package app.mygs.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class PlayingRingTest {
 @Test fun ringBreathesFromFullToLowAndBack(){
  assertEquals(1f,ringAlpha(0f),1e-6f)
  assertEquals(RING_LOW,ringAlpha(0.5f),1e-6f)
  assertEquals(1f,ringAlpha(1f),1e-6f)
  assertEquals((1f+RING_LOW)/2,ringAlpha(0.25f),1e-6f)
 }
}
