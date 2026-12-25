package app.mygs.phone.controllers

import app.mygs.core.settings.RowSpec
import app.mygs.core.virtual.Activation
import app.mygs.core.virtual.Control
import app.mygs.core.virtual.EditHistory
import app.mygs.core.virtual.GyroMode
import app.mygs.core.virtual.GyroSetting
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.Send
import app.mygs.core.virtual.Side
import app.mygs.core.virtual.VirtualController
import app.mygs.core.virtual.defaults
import app.mygs.core.virtual.place
import app.mygs.receiver.PadBit
import app.mygs.receiver.VirtualPad
import org.junit.Assert.*
import org.junit.Test

class EditorTest {
 private val w=800f;private val h=360f
 private fun vc(vararg c:Control,kind:Kind=Kind.XBOX,gyro:GyroSetting=GyroSetting())=VirtualController("v","V",kind,c.toList(),gyro)
 private fun edits(start:VirtualController)=EditHistory(start).let{hist->hist to ({g:Any?,f:(VirtualController)->VirtualController->hist.apply(g,f)} as Edit)}

 @Test fun resizing_is_held_to_its_limits() {
  val b=Control.Button("b",0.5f,0.5f,send=Send.SOUTH)
  assertEquals(40f,resized(b,10f).size);assertEquals(160f,resized(b,500f).size);assertEquals(96f,resized(b,96f).size)
  val m=Control.MouseArea("m",0.5f,0.5f).area(0.01f,2f)
  assertEquals(0.1f,m.width,1e-6f);assertEquals(1f,m.height,1e-6f)
 }

 @Test fun a_control_can_move_and_grow_into_the_top_left_corner() {
  val off=kept(Control.Button("b",1.4f,-0.3f,56f,send=Send.SOUTH),w,h)
  val r=place(off,w,h)
  assertEquals(w,r.right,1e-3f);assertEquals(0f,r.top,1e-3f)
  // Its stored centre is where it shows, so a later screen does not move it back off.
  assertEquals((r.left+r.right)/2/w,off.x,1e-6f)
  val corner=place(kept(Control.Button("c",0f,0f,56f,send=Send.SOUTH),w,h),w,h)
  assertEquals(0f,corner.left,1e-3f);assertEquals(0f,corner.top,1e-3f)
  // Growing a control near the corner keeps it on screen and stores it where it shows.
  val near=Control.Button("n",60f/w,30f/h,40f,send=Send.SOUTH)
  val (hist,edit)=edits(vc(near))
  (controlRows(hist.current,near,w,h,edit).single{it.key=="size"} as RowSpec.Slider).change(120)
  val grown=hist.current.controls.single();val g=place(grown,w,h)
  assertEquals(120f,grown.size);assertEquals(0f,g.left,1e-3f);assertEquals(0f,g.top,1e-3f)
  assertEquals((g.left+g.right)/2/w,grown.x,1e-6f);assertEquals((g.top+g.bottom)/2/h,grown.y,1e-6f)
  // A mouse area widened past the edge is stored where it shows.
  val m=Control.MouseArea("m",0.9f,0.5f,width=0.2f,height=0.5f)
  val (hm,em)=edits(vc(m))
  (controlRows(hm.current,m,w,h,em).single{it.key=="width"} as RowSpec.Slider).change(60)
  val wide=hm.current.controls.single();val r2=place(wide,w,h)
  assertEquals(w,r2.right,1e-3f);assertEquals((r2.left+r2.right)/2/w,wide.x,1e-6f)
 }

 @Test fun removing_the_gyros_held_control_moves_the_hold_or_makes_it_always() {
  val a=Control.Button("a",0.2f,0.5f,send=Send.SOUTH);val b=Control.Button("b",0.6f,0.5f,send=Send.EAST);val g=Control.Gyro("g",0.4f,0.4f)
  val held=vc(g,a,b,gyro=GyroSetting(mode=GyroMode.MOUSE,active=Activation.HOLDING,holdControl="a"))
  val moved=removeControl(held,"a")
  assertEquals(listOf("g","b"),moved.controls.map{it.id});assertEquals("b",moved.gyro.holdControl);assertEquals(Activation.HOLDING,moved.gyro.active)
  val alone=removeControl(moved,"b")
  assertEquals(Activation.ALWAYS,alone.gyro.active);assertNull(alone.gyro.holdControl)
  assertEquals(held.gyro,removeControl(held,"b").gyro)
 }

 @Test fun added_controls_take_what_the_layout_lacks() {
  val pad=defaults().first{it.kind==Kind.XBOX}
  val (withButton,id)=addControl(pad,Palette.BUTTON,w,h)
  val b=withButton.controls.single{it.id==id} as Control.Button
  assertTrue(pad.controls.none{it is Control.Button&&it.send==b.send})
  assertEquals(0.5f,b.x,1e-6f);assertEquals(0.5f,b.y,1e-6f)
  val (two,id2)=addControl(withButton,Palette.BUTTON,w,h)
  assertNotEquals(id,id2);assertEquals(two.controls.size,two.controls.map{it.id}.toSet().size)
  val left=vc(Control.Stick("l",0.2f,0.5f,side=Side.LEFT))
  assertEquals(Side.RIGHT,(addControl(left,Palette.STICK,w,h).let{(v,i)->v.controls.single{it.id==i}} as Control.Stick).side)
  val key=addControl(vc(),Palette.KEY,w,h).let{(v,i)->v.controls.single{it.id==i}} as Control.Key
  assertEquals(57,key.evdev);assertEquals("Space",key.label)
  val clicks=vc(Control.Click("c",0.5f,0.5f,button=0))
  assertEquals(1,(addControl(clicks,Palette.CLICK,w,h).let{(v,i)->v.controls.single{it.id==i}} as Control.Click).button)
 }

 @Test fun the_key_list_is_whole_and_labelled() {
  assertEquals(KEYS.size,KEYS.map{it.value}.toSet().size)
  assertEquals(listOf("W","A","S","D"),WASD.map(::keyLabel))
  assertEquals(listOf("Up","Left","Down","Right"),ARROWS.map(::keyLabel))
  assertEquals("Space",keyLabel(57));assertEquals("1",keyLabel(2));assertEquals("0",keyLabel(11));assertEquals("F10",keyLabel(68))
  assertEquals("Key 999",keyLabel(999))
 }

 @Test fun sends_offers_the_kinds_buttons_and_presets_set_four_keys() {
  val b=Control.Button("b",0.5f,0.5f,send=Send.SOUTH)
  val (hist,edit)=edits(vc(b,kind=Kind.PS5))
  val sends=controlRows(hist.current,b,w,h,edit).single{it.key=="sends"} as RowSpec.Pick<*>
  assertEquals("Cross",sends.choices.first{it.value==Send.SOUTH}.label)
  @Suppress("UNCHECKED_CAST") (sends as RowSpec.Pick<Send>).change(Send.EAST)
  assertEquals(Send.EAST,(hist.current.controls.single() as Control.Button).send)

  val k=Control.StickKeys("k",0.5f,0.5f)
  val (h2,e2)=edits(vc(k))
  @Suppress("UNCHECKED_CAST") (controlRows(h2.current,k,w,h,e2).single{it.key=="sends"} as RowSpec.Pick<String?>).change("arrows")
  val s=h2.current.controls.single() as Control.StickKeys
  assertEquals(ARROWS,listOf(s.up,s.left,s.down,s.right))
  // Sensors have no size, opacity, sends or tick.
  assertTrue(controlRows(h2.current,Control.Gyro("g",0.5f,0.5f),w,h,e2).isEmpty())
 }

 @Test fun a_slider_drag_is_one_undo_and_undo_back_to_saved_is_no_change() {
  val b=Control.Button("b",0.5f,0.5f,opacity=0.6f,send=Send.SOUTH)
  val start=vc(b)
  val (hist,edit)=edits(start)
  for(v in listOf(50,40,30))(controlRows(hist.current,b,w,h,edit).single{it.key=="opacity"} as RowSpec.Slider).change(v)
  assertEquals(0.3f,hist.current.controls.single().opacity,1e-6f)
  assertNotEquals(start,hist.current)
  hist.undo()
  assertEquals(start,hist.current)
 }

 @Test fun holding_a_control_for_the_gyro_starts_on_the_first_control() {
  val b=Control.Button("b",0.5f,0.5f,send=Send.SOUTH)
  val (hist,edit)=edits(vc(Control.Gyro("g",0.2f,0.2f),b,gyro=GyroSetting(mode=GyroMode.MOUSE)))
  @Suppress("UNCHECKED_CAST") (gyroRows(hist.current,edit).single{it.key=="gyro_active"} as RowSpec.Pick<Activation>).change(Activation.HOLDING)
  assertEquals(Activation.HOLDING,hist.current.gyro.active);assertEquals("b",hist.current.gyro.holdControl)
  assertTrue(gyroRows(hist.current,edit).any{it.key=="gyro_hold"})
  assertEquals(listOf("gyro"),gyroRows(vc(),edit).map{it.key})
 }

 @Test fun the_d_pad_moves_the_choice_to_the_nearest_control_that_way() {
  val a=Control.Button("a",0.2f,0.5f,send=Send.SOUTH);val b=Control.Button("b",0.6f,0.5f,send=Send.EAST)
  val c=Control.Button("c",0.4f,0.45f,send=Send.WEST);val d=Control.Button("d",0.2f,0.9f,send=Send.NORTH)
  val all=listOf(a,b,c,d)
  assertEquals(c,nextControl(all,a,1,0,w,h))
  assertEquals(d,nextControl(all,a,0,1,w,h))
  assertNull(nextControl(all,a,-1,0,w,h))
  assertEquals(a,nextControl(all,null,1,0,w,h))
 }

 @Test fun a_touch_takes_the_control_above_the_mouse_area() {
  val m=Control.MouseArea("m",0.5f,0.5f,width=1f,height=1f);val b=Control.Button("b",0.5f,0.5f,send=Send.SOUTH)
  assertEquals(b,controlAt(vc(b,m),400f,180f,w,h))
  assertEquals(m,controlAt(vc(b,m),100f,100f,w,h))
 }

 @Test fun the_readout_says_what_is_sent() {
  val pad=VirtualPad()
  assertEquals("Nothing pressed",readout(Kind.XBOX,pad,BooleanArray(256),0,IntArray(2),IntArray(2)))
  pad.buttons=(1 shl PadBit.SOUTH) or (1 shl PadBit.L2);pad.leftStick[0]=0.5f;pad.triggers[0]=0.8f
  val keys=BooleanArray(256).also{it[17]=true}
  val text=readout(Kind.XBOX,pad,keys,1,intArrayOf(12,-3),IntArray(2))
  assertEquals("A  Left 0.50, 0.00  LT 80%  W  Left click  Mouse 12, -3",text)
 }
}
