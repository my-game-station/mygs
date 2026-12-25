package app.mygs.core.stream

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class GameReadyTest {
 @Test fun startupFailuresUseTheCode(){
  assertEquals("The game window did not open.",hostWords("host diagnostic",error=JSONObject().put("code","game-window-never-shown")))
  assertEquals("The host needs MyGS reinstalled to repair Streamscope.",hostWords("host diagnostic",error=JSONObject().put("code","streamscope-repair")))
  assertEquals("The game window opened but showed no picture.",hostWords("host diagnostic",error=JSONObject().put("code","game-first-frame-missing")))
  assertEquals("The game did not start.",hostWords("host diagnostic",error=JSONObject().put("code","game-not-started")))
  assertEquals("The game could not move here. It keeps playing on GamingPc.",hostWords("host diagnostic","GamingPc",JSONObject().put("code","takeover-failed")))
 }
 @Test fun launchRefusalsUseReceiverMessages(){
  val diagnostic="owner launch operation rejected (404)"
  for(code in listOf("installation-not-ready","not-installed")){
   assertEquals("Finish installing this game on the host first.",hostWords(diagnostic,error=JSONObject().put("code",code)))
  }
  assertEquals("This game could not start on the host.",hostWords(diagnostic,error=JSONObject().put("code","store-failed")))
  assertEquals("This game could not start on the host.",hostWords("",error=JSONObject().put("code","store-failed")))
 }
}
