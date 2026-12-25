package app.mygs.receiver.tv

import org.junit.Assert.*
import org.junit.Test

class StreamMatrixTest {
 @Test fun resolutionCommandBecomesTheRowsLiveRequest(){
  assertEquals("""{"display.resolution":"1920x1080"}""",liveResolution("1920x1080").toString())
  assertEquals("""{"display.resolution":"auto"}""",liveResolution("follow").toString())
  assertNull(liveResolution("1921x1080"))
  assertNull(liveResolution("big"))
 }
}
