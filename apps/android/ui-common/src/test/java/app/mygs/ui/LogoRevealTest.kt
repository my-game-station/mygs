package app.mygs.ui

import org.junit.Assert.*
import org.junit.Test

class LogoRevealTest {
 @Test fun onlyALateLogoNeedsToFade(){
  assertEquals(0f,logoFirstAlpha(ready=false))
  assertEquals(1f,logoFirstAlpha(ready=true))
 }
}
