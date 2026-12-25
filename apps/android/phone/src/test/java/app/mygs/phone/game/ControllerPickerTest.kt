package app.mygs.phone.game

import app.mygs.core.virtual.*
import org.junit.Assert.*
import org.junit.Test

class ControllerPickerTest {
 private val mine=VirtualController("mine","Mine",Kind.XBOX,listOf(Control.Button("a",0.5f,0.5f,send=Send.SOUTH)),GyroSetting())
 private val keysOnPad=VirtualController("keys","Pad with Esc",Kind.XBOX,listOf(Control.Key("esc",0.1f,0.1f,evdev=1,label="Esc")),GyroSetting())

 @Test fun keyboard_layouts_disabled_without_keyboard() {
  val picks=pickerChoices(defaults()+mine+keysOnPad,keyboardAllowed=false)
  val off=picks.filter{!it.enabled}
  assertEquals(listOf("default-kbm","keys"),off.map{it.vc.id})
  off.forEach{assertEquals("Keyboard and mouse are not available on this host",it.note)}
  assertTrue(picks.filter{it.enabled}.all{it.note==null})
  assertTrue(pickerChoices(defaults()+mine+keysOnPad,keyboardAllowed=true).all{it.enabled&&it.note==null})
 }

 @Test fun default_first() {
  // The ready-made ones lead, in their own order, then the owner's as stored.
  val picks=pickerChoices(listOf(mine)+defaults().reversed()+keysOnPad,keyboardAllowed=true)
  assertEquals(listOf("default-xbox","default-ps5","default-kbm","mine","keys"),picks.map{it.vc.id})
 }

 @Test fun a_game_without_a_default_gets_its_likely_kind() {
  assertEquals("default-ps5",fallbackController("ps5"))
  assertEquals("default-ps5",fallbackController("PPSSPP"))
  assertEquals("default-xbox",fallbackController("steam"))
  assertEquals("default-xbox",fallbackController("emulator"))
 }
}
