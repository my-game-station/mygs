package app.mygs.receiver.tv

import android.view.KeyEvent
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EscapeBackTest {
 @Test fun escapeIsBackOutsideAStreamOnly(){
  assertTrue(escapeIsBack(KeyEvent.KEYCODE_ESCAPE,streaming=false,launcher=true))
  assertFalse(escapeIsBack(KeyEvent.KEYCODE_ESCAPE,streaming=true,launcher=true))
  assertFalse(escapeIsBack(KeyEvent.KEYCODE_BACK,streaming=false,launcher=true))
 }
 @Test fun mygsTvKeepsItsEscape(){
  assertFalse(escapeIsBack(KeyEvent.KEYCODE_ESCAPE,streaming=false,launcher=false))
 }
}
