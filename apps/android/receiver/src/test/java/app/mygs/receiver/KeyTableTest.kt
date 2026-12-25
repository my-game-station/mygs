package app.mygs.receiver
import org.junit.Assert.*
import org.junit.Test
class KeyTableTest {
 /** Every evdev code scancode_to_evdev (mss/window/src/keys.rs) can return. */
 private val keysRs:Set<Int> = buildSet{
  addAll(intArrayOf(30,48,46,32,18,33,34,35,23,36,37,38,50,49,24,25,16,19,31,20,22,47,17,45,21,44).toList())
  addAll(2..11);addAll(intArrayOf(28,1,14,15,57,12,13,26,27,43,39,40,41,51,52,53,58).toList())
  addAll(59..68);addAll(intArrayOf(87,88,99,70,119,110,102,104,111,107,109,106,105,108,103,69,98,55,74,78,96).toList())
  addAll(intArrayOf(79,80,81,75,76,77,71,72,73,82,83,86,127,116,117,113,115,114).toList())
  addAll(183..194);addAll(intArrayOf(29,42,56,125,97,54,100,126).toList())
 }
 /** The ones an Android keyboard has no key code for, or that stay the device's. */
 private val notSent=setOf(86,127,116,113,114,115)+(183..194)
 @Test fun covers_the_host_key_list(){
  assertEquals(keysRs-notSent,KeyTable.table.values.toSet())
 }
 @Test fun no_two_keys_share_a_position(){
  assertEquals(KeyTable.table.size,KeyTable.table.values.toSet().size)
 }
 @Test fun spot_checks(){
  assertEquals(30,KeyTable.evdev(android.view.KeyEvent.KEYCODE_A));assertEquals(11,KeyTable.evdev(android.view.KeyEvent.KEYCODE_0))
  assertEquals(88,KeyTable.evdev(android.view.KeyEvent.KEYCODE_F12));assertEquals(125,KeyTable.evdev(android.view.KeyEvent.KEYCODE_META_LEFT))
  assertEquals(96,KeyTable.evdev(android.view.KeyEvent.KEYCODE_NUMPAD_ENTER));assertNull(KeyTable.evdev(android.view.KeyEvent.KEYCODE_VOLUME_UP))
 }
 @Test fun relative_motion_keeps_the_fraction(){
  val f=Fraction();var total=0
  repeat(10){total+=f.add(0.25f)}
  assertEquals(2,total)
  val g=Fraction();var back=0;repeat(10){back+=g.add(-0.25f)};assertEquals(-2,back)
  assertEquals(0,Fraction().add(0.9f))
 }
}
