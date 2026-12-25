package app.mygs.receiver

import org.junit.Assert.assertEquals
import org.junit.Test

class MicrophoneCaptureTest {
 @Test fun nothing_is_recorded_unless_the_setting_the_permission_and_the_host_all_agree(){
  for(setting in listOf(false,true))for(granted in listOf(false,true))for(host in listOf(false,true))
   assertEquals(setting&&granted&&host,MicrophoneCapture.wanted(setting,granted,host))
  // 20 ms of 48 kHz: the frame the bridge takes.
  assertEquals(MicrophoneCapture.RATE/50,MicrophoneCapture.FRAME)
 }
}
