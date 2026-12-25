package app.mygs.receiver
import android.view.KeyEvent
/**
 * Android key codes to the Linux evdev positions the host takes; the same set as mss/window/src/keys.rs.
 * Left out on purpose: volume and Menu keys (they stay the device's), power, and F13 to F24 (Android has no codes for them).
 */
object KeyTable {
 private val letters=intArrayOf(30,48,46,32,18,33,34,35,23,36,37,38,50,49,24,25,16,19,31,20,22,47,17,45,21,44)
 /** The top row from KEYCODE_0: 0, then 1 to 9. */
 private val digits=intArrayOf(11,2,3,4,5,6,7,8,9,10)
 /** KEYCODE_NUMPAD_0 to 9 are evdev KEY_KP0 (82), KP1..KP9. */
 private val keypad=intArrayOf(82,79,80,81,75,76,77,71,72,73)
 private val others=mapOf(
  KeyEvent.KEYCODE_SPACE to 57,KeyEvent.KEYCODE_ENTER to 28,KeyEvent.KEYCODE_ESCAPE to 1,KeyEvent.KEYCODE_TAB to 15,KeyEvent.KEYCODE_DEL to 14,
  KeyEvent.KEYCODE_MINUS to 12,KeyEvent.KEYCODE_EQUALS to 13,KeyEvent.KEYCODE_LEFT_BRACKET to 26,KeyEvent.KEYCODE_RIGHT_BRACKET to 27,KeyEvent.KEYCODE_BACKSLASH to 43,
  KeyEvent.KEYCODE_SEMICOLON to 39,KeyEvent.KEYCODE_APOSTROPHE to 40,KeyEvent.KEYCODE_GRAVE to 41,KeyEvent.KEYCODE_COMMA to 51,KeyEvent.KEYCODE_PERIOD to 52,KeyEvent.KEYCODE_SLASH to 53,
  KeyEvent.KEYCODE_CAPS_LOCK to 58,KeyEvent.KEYCODE_SCROLL_LOCK to 70,KeyEvent.KEYCODE_SYSRQ to 99,KeyEvent.KEYCODE_BREAK to 119,
  KeyEvent.KEYCODE_INSERT to 110,KeyEvent.KEYCODE_FORWARD_DEL to 111,KeyEvent.KEYCODE_MOVE_HOME to 102,KeyEvent.KEYCODE_MOVE_END to 107,KeyEvent.KEYCODE_PAGE_UP to 104,KeyEvent.KEYCODE_PAGE_DOWN to 109,
  KeyEvent.KEYCODE_DPAD_UP to 103,KeyEvent.KEYCODE_DPAD_DOWN to 108,KeyEvent.KEYCODE_DPAD_LEFT to 105,KeyEvent.KEYCODE_DPAD_RIGHT to 106,
  KeyEvent.KEYCODE_NUM_LOCK to 69,KeyEvent.KEYCODE_NUMPAD_DIVIDE to 98,KeyEvent.KEYCODE_NUMPAD_MULTIPLY to 55,KeyEvent.KEYCODE_NUMPAD_SUBTRACT to 74,KeyEvent.KEYCODE_NUMPAD_ADD to 78,
  KeyEvent.KEYCODE_NUMPAD_ENTER to 96,KeyEvent.KEYCODE_NUMPAD_DOT to 83,KeyEvent.KEYCODE_NUMPAD_EQUALS to 117,
  KeyEvent.KEYCODE_CTRL_LEFT to 29,KeyEvent.KEYCODE_SHIFT_LEFT to 42,KeyEvent.KEYCODE_ALT_LEFT to 56,KeyEvent.KEYCODE_META_LEFT to 125,
  KeyEvent.KEYCODE_CTRL_RIGHT to 97,KeyEvent.KEYCODE_SHIFT_RIGHT to 54,KeyEvent.KEYCODE_ALT_RIGHT to 100,KeyEvent.KEYCODE_META_RIGHT to 126,
 )
 /** KEYCODE_F1 to F12 are 131 to 142: evdev 59 to 68, then F11 87 and F12 88. */
 private val fKeys=intArrayOf(59,60,61,62,63,64,65,66,67,68,87,88)
 val table:Map<Int,Int> = HashMap(others).apply{
  letters.forEachIndexed{i,c->put(KeyEvent.KEYCODE_A+i,c)}
  digits.forEachIndexed{i,c->put(KeyEvent.KEYCODE_0+i,c)}
  keypad.forEachIndexed{i,c->put(KeyEvent.KEYCODE_NUMPAD_0+i,c)}
  fKeys.forEachIndexed{i,c->put(KeyEvent.KEYCODE_F1+i,c)}
 }
 fun evdev(keyCode:Int):Int?=table[keyCode]
}
