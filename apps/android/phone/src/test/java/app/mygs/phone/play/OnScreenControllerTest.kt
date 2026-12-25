package app.mygs.phone.play

import app.mygs.core.virtual.Control
import app.mygs.core.virtual.GyroMode
import app.mygs.core.virtual.GyroSetting
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.Send
import app.mygs.core.virtual.Template
import app.mygs.core.virtual.VirtualController
import app.mygs.core.virtual.defaults
import app.mygs.core.virtual.newController
import app.mygs.core.virtual.place
import app.mygs.receiver.Allowed
import app.mygs.receiver.InputCapture
import app.mygs.receiver.PadBit
import app.mygs.receiver.Source
import app.mygs.receiver.VirtualPad
import org.junit.Assert.*
import org.junit.Test
import app.mygs.core.virtual.RectDp

class OnScreenControllerTest {
 private fun vc(vararg c:Control,gyro:GyroSetting=GyroSetting())=VirtualController("v","V",Kind.XBOX,c.toList(),gyro)

 @Test fun a_saved_control_stays_in_the_top_left_corner() {
  val corner=Control.Button("a",0.03f,0.06f,56f,send=Send.SOUTH)
  val out=touchLayout(vc(corner)).controls.single()
  assertSame(corner,out)
  val bounds=place(out,800f,360f)
  assertEquals(0f,bounds.left,1e-3f)
  assertEquals(0f,bounds.top,1e-3f)
 }

 @Test fun sensors_are_left_out_and_the_mouse_area_stays_beneath() {
  val mouse=Control.MouseArea("m",0.5f,0.5f,width=1f,height=1f)
  val out=touchLayout(vc(mouse,Control.Gyro("g",0.03f,0.06f),Control.Vibration("v",0.5f,0.5f))).controls
  assertEquals(listOf(mouse),out)
 }

 @Test fun the_default_layouts_never_overlap_at_common_sizes() {
  fun meets(a:RectDp,b:RectDp)=a.left<b.right&&b.left<a.right&&a.top<b.bottom&&b.top<a.bottom
  for(d in defaults())for(w in listOf(640f,720f,800f,900f))for(h in listOf(360f,412f)){
   val cs=touchLayout(d).controls.filterNot{it is Control.MouseArea}
   assertEquals(d.controls.filterNot{it is Control.MouseArea},cs)
   val rs=cs.map{it.id to place(it,w,h)}
   for(i in rs.indices){
    for(j in i+1 until rs.size)assertFalse("${d.id} ${rs[i].first} meets ${rs[j].first} at $w x $h",meets(rs[i].second,rs[j].second))
   }
  }
 }

 @Test fun motion_runs_only_for_a_layout_that_uses_it() {
  assertFalse(defaults().any(::usesMotion))
  assertTrue(usesMotion(vc(gyro=GyroSetting(GyroMode.STICK))))
  assertTrue(usesMotion(vc(Control.Accelerometer("a",0.5f,0.5f)).copy(kind=Kind.PS5)))
  // Only a PS5 carries motion to the host: an Xbox's sensor control runs no sensors.
  assertFalse(usesMotion(vc(Control.Accelerometer("a",0.5f,0.5f))))
  assertTrue(usesMotion(newController(Template.MOTION,"Motion")))
 }

 @Test fun the_output_writes_the_session_pad_keys_mouse_and_ticks() {
  val capture=InputCapture();val target=VirtualPad();var ticks=0
  capture.source=Source.Virtual(target);capture.allowed=Allowed(keyboard=true,mouse=true,buttons=true,scroll=true)
  val out=CaptureOut(capture,target){ticks++}
  val p=VirtualPad().apply{buttons=1 shl PadBit.SOUTH;leftStick[0]=0.5f;triggers[1]=0.7f;dpad[1]=-1}
  out.pad(p);out.key(30,true);out.key(42,true);out.key(42,false);out.mouse(3,4);out.scroll(1,-2);out.clicks(2);out.tick()
  assertEquals(1 shl PadBit.SOUTH,target.buttons);assertEquals(0.5f,target.leftStick[0]);assertEquals(0.7f,target.triggers[1]);assertEquals(-1,target.dpad[1])
  assertNotSame(p.leftStick,target.leftStick)
  assertTrue(out.keys[30]);assertFalse(out.keys[42]);assertEquals(2,out.clickBits);assertEquals(1,ticks);assertEquals(1,out.changes)
  val s=capture.snapshot()
  // The released tap of key 42 stays in this snapshot (short-press protection).
  assertEquals(30,s.getJSONArray("keyboard_keys").getInt(0));assertEquals(2,s.getJSONArray("keyboard_keys").length())
  assertEquals(3,s.getJSONArray("mouse_delta").getInt(0));assertEquals(4,s.getJSONArray("mouse_delta").getInt(1))
  assertEquals(1,s.getJSONArray("mouse_scroll").getInt(0));assertEquals(-2,s.getJSONArray("mouse_scroll").getInt(1))
  assertEquals(2,s.getInt("mouse_buttons"))
 }
}
