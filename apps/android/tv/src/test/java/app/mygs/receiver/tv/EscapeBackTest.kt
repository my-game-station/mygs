package app.mygs.receiver.tv

import android.view.KeyEvent
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EscapeBackTest {
 @Test fun escapeIsBackOutsideAStreamOnly(){
  assertTrue(escapeIsBack(KeyEvent.KEYCODE_ESCAPE,streaming=false))
  assertFalse(escapeIsBack(KeyEvent.KEYCODE_ESCAPE,streaming=true))
  assertFalse(escapeIsBack(KeyEvent.KEYCODE_BACK,streaming=false))
 }
}
