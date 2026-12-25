package app.mygs.phone.devices

import app.mygs.core.hosts.PairedHost
import app.mygs.core.join.AttachNative
import app.mygs.core.join.Roster
import app.mygs.core.virtual.ControllerChoice.Active
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.defaults
import app.mygs.receiver.ControllerType
import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticPattern
import app.mygs.receiver.HapticRouter
import app.mygs.receiver.HapticSettings
import org.junit.Assert.*
import org.junit.Test

class JoinPlayerTest {
 private class Quiet:AttachNative {
  override fun command(json:String){}
  override fun input(json:String){}
  override fun poll():String?=null
  override fun close(){}
 }
 private object NoMotor:HapticActuator {
  override val available=false;override val amplitudeControl=false
  override fun play(pattern:HapticPattern){}
  override fun cancel(){}
 }
 private val xbox=defaults().first{it.kind==Kind.XBOX}

 // The screen stays on while the on-screen controller plays, also when it takes over mid-join, and sleeps with a pad.
 @Test fun every_controller_that_starts_playing_is_reported_so_the_screen_follows_it() {
  val j=JoinPlayer(HapticRouter(NoMotor){0L},"install",{_,_->Quiet()},{emptyList()})
  val seen=ArrayList<Active>()
  j.picked={seen+=it}
  val host=PairedHost("id","Laptop","1.1.1.1:1",ByteArray(0))
  assertTrue(j.start(host,Roster(running=true,instance="i"),Active.Physical(7,ControllerType.XBOX),xbox,HapticSettings(),1f))
  assertTrue(seen.last() is Active.Physical)
  // The pad's battery dies: Auto brings the on-screen controller back.
  j.padGone(7)
  assertTrue(seen.last() is Active.Virtual)
  // Swapped to a pad by hand from the sheet.
  j.swap(Active.Physical(7,ControllerType.XBOX),xbox)
  assertTrue(seen.last() is Active.Physical)
  assertEquals(3,seen.size)
 }
 // One controller per phone: a Play still looking up its values would start the stream beside the join.
 @Test fun no_join_while_a_play_looks_up_its_game() {
  val activity=java.io.File("src/main/java/app/mygs/phone/PhoneActivity.kt").readText()
  assertTrue(activity.contains("if(app.player.active||streamLookup?.isActive==true||!app.joiner.start("))
 }
 // KeyEvent's getters are final, so the path is read from the source: with the sheet open the pad's keys and sticks reach it.
 @Test fun the_open_join_sheet_takes_the_playing_pads_keys() {
  val player=java.io.File("src/main/java/app/mygs/phone/devices/JoinPlayer.kt").readText()
  assertTrue(player.contains("if(!active||physical()==null||menu)return false"))
  assertTrue(player.contains("if(!active||physical()==null||menu||!e.isFromSource"))
  assertTrue(java.io.File("src/main/java/app/mygs/phone/devices/JoinScreen.kt").readText().contains("DisposableEffect(menu){j.menu=menu;onDispose{j.menu=false}}"))
 }
}
