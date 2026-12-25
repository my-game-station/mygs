package app.mygs.ui.group

import org.junit.Assert.assertEquals
import org.junit.Test

class GroupScreensTest {
 @Test fun countdown_reads_minutes_and_two_digit_seconds(){
  assertEquals("1:40",countdown(100))
  assertEquals("0:05",countdown(5))
  assertEquals("0:00",countdown(-3))
 }
}
