package app.mygs.core.stream

import app.mygs.core.stream.ConnectStage.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ConnectStageTest {
 @Test fun stagesFollowTheStart(){
  assertEquals(HANDSHAKE,ConnectStage.at(false,false,false,false))
  assertEquals(LAUNCH,ConnectStage.at(true,false,false,false))
  assertEquals(LAUNCH,ConnectStage.at(true,true,false,false))
  assertEquals(UDP_MEDIA,ConnectStage.at(true,true,true,false))
  assertEquals(FIRST_FRAME,ConnectStage.at(true,true,true,true))
 }

 @Test fun distrustFailsThePairingCheck(){
  assertEquals(PAIRING,ConnectStage.refused("revoked",LAUNCH))
  assertEquals(LAUNCH,ConnectStage.refused("busy",LAUNCH))
 }

 @Test fun failureNamesStageAndHint(){assertTrue(UDP_MEDIA.failure().startsWith("UDP media path failed: "))}
}
