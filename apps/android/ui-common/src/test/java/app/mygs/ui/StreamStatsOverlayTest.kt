package app.mygs.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class StreamStatsOverlayTest {
 @Test fun latencyLineShowsOnlyMeasuredFigures(){
  assertEquals("Capture 2.5  Encode 4.2  RTT 12.0 ms",latencyLine(2.5,4.2,12.0))
  assertEquals("Encode 4.2  RTT 12.0 ms",latencyLine(null,4.2,12.0))
  assertEquals("Capture 2.5  RTT 12.0 ms",latencyLine(2.5,null,12.0))
  assertEquals("Capture 2.5 ms",latencyLine(2.5,null,null))
  assertNull(latencyLine(null,null,null))
 }
}
