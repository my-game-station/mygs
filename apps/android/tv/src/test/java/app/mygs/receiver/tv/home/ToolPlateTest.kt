package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Test

class ToolPlateTest {
 @Test fun aPillShadowReachesOneBlurPastItsSides(){
  // Search: a 98 x 30 pill with a 10 blur; the stretched round shadow ends 10 past each side, clear of the bell.
  val stretch=toolShadowStretch(98f,30f,10f)
  assertEquals(10f,stretch*(30f/2+10f)-98f/2,0.001f)
 }
 @Test fun anIconShadowStaysRound(){
  assertEquals(1f,toolShadowStretch(30f,30f,10f),0f)
  assertEquals(1f,toolShadowStretch(20f,30f,10f),0f)
 }
}
