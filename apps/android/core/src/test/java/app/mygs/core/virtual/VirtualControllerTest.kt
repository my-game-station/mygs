package app.mygs.core.virtual

import app.mygs.core.settings.FakePrefs
import app.mygs.receiver.ControllerType
import app.mygs.receiver.PadBit
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VirtualControllerTest {
 private val every=listOf<Control>(
  Control.Button("b",0.1f,0.2f,60f,0.5f,false,Send.NORTH),
  Control.Stick("s",0.2f,0.3f,120f,0.7f,true,Side.RIGHT,floating=false),
  Control.DPad("d",0.3f,0.4f,110f),
  Control.Trigger("t",0.4f,0.5f,64f,side=Side.LEFT),
  Control.Touchpad("tp",0.5f,0.3f,120f),
  Control.Key("k",0.6f,0.6f,56f,evdev=57,label="Space"),
  Control.StickKeys("sk",0.15f,0.65f,140f,up=103,left=105,down=108,right=106),
  Control.MouseArea("m",0.7f,0.5f,144f,gain=1.5f,width=0.4f,height=0.8f),
  Control.Click("c",0.8f,0.8f,64f,button=2),
  Control.Scroll("sc",0.9f,0.5f,64f),
  Control.Gyro("g",0.5f,0.5f,48f),
  Control.Accelerometer("a",0.5f,0.6f,48f),
  Control.Vibration("v",0.5f,0.7f,48f))
 private val mixed=VirtualController("11111111-1111-1111-1111-111111111111","Mine",Kind.PS5,every,
  GyroSetting(GyroMode.STICK,1.25f,Activation.HOLDING,"b"))

 @Test fun round_trip_keeps_every_control(){
  val prefs=FakePrefs()
  VirtualControllers(prefs).save(mixed)
  val back=VirtualControllers(prefs).all().single{it.id==mixed.id}
  assertEquals(mixed,back)
  assertEquals(1,JSONObject(prefs.map["all"] as String).getInt("version"))
 }

 @Test fun ready_made_controls_are_light_and_a_stored_opacity_is_kept(){
  assertTrue(DEFAULT_OPACITY<0.6f)
  defaults().flatMap{it.controls}.forEach{assertEquals(it.id,DEFAULT_OPACITY,it.opacity)}
  // A layout saved at the old 60% keeps it.
  val prefs=FakePrefs()
  val old=mixed.copy(controls=listOf(Control.Button("b",0.1f,0.2f,60f,0.6f,true,Send.SOUTH)))
  VirtualControllers(prefs).save(old)
  assertEquals(0.6f,VirtualControllers(prefs).all().single{it.id==old.id}.controls.single().opacity)
 }

 @Test fun stored_without_tick_reads_each_control_default(){
  val defaults=mixed.copy(controls=every.map{when(it){
   is Control.Button->it.copy(tick=true);is Control.Stick->it.copy(tick=true);is Control.DPad->it.copy(tick=true);is Control.Trigger->it.copy(tick=true)
   is Control.Key->it.copy(tick=true);is Control.StickKeys->it.copy(tick=true);is Control.Click->it.copy(tick=true)
   is Control.Touchpad->it.copy(tick=false);is Control.MouseArea->it.copy(tick=false);is Control.Scroll->it.copy(tick=false)
   is Control.Gyro->it.copy(tick=false);is Control.Accelerometer->it.copy(tick=false);is Control.Vibration->it.copy(tick=false)}})
  assertEquals(defaults.controls.map{it.tick},listOf(true,true,true,true,false,true,true,false,true,false,false,false,false))
  assertFalse(Control.MouseArea("m",0f,0f).tick);assertTrue(Control.Button("b",0f,0f,send=Send.SOUTH).tick)
  val prefs=FakePrefs()
  VirtualControllers(prefs).save(mixed)
  val doc=JSONObject(prefs.map["all"] as String)
  val stored=doc.getJSONArray("controllers").getJSONObject(0).getJSONArray("controls")
  for(i in 0 until stored.length())stored.getJSONObject(i).remove("tick")
  prefs.map["all"]=doc.toString()
  assertEquals(defaults,VirtualControllers(prefs).all().single{it.id==mixed.id})
 }

 @Test fun bad_entry_is_skipped(){
  val prefs=FakePrefs()
  val store=VirtualControllers(prefs)
  store.save(mixed)
  val doc=JSONObject(prefs.map["all"] as String)
  doc.getJSONArray("controllers").put(JSONObject().put("id","x").put("kind","nonsense")).put("not an object")
  prefs.map["all"]=doc.toString()
  assertEquals(listOf("default-xbox","default-ps5","default-kbm",mixed.id),store.all().map{it.id})
  prefs.map["all"]="{broken"
  assertEquals(3,store.all().size)
 }

 @Test fun place_clamps_on_16_9_and_21_9(){
  val c=Control.Button("b",0.98f,0.5f,120f,send=Send.SOUTH)
  for((w,h) in listOf(640f to 360f,840f to 360f)){
   val r=place(c,w,h)
   assertTrue(r.left>=0f&&r.top>=0f&&r.right<=w&&r.bottom<=h)
   assertEquals(120f,r.right-r.left,0.001f)
   assertEquals(w,r.right,0.001f)
  }
  // Too big for the screen: at most 40% of the short side.
  val r=place(Control.Stick("s",0.5f,0.5f,500f,side=Side.LEFT),640f,360f)
  assertEquals(144f,r.bottom-r.top,0.001f)
  val corner=place(Control.DPad("d",0f,1f,100f),640f,360f)
  assertEquals(RectDp(0f,260f,100f,360f),corner)
 }

 @Test fun for_join_strips_keyboard_and_mouse(){
  assertTrue(mixed.hasKeyboardOrMouse())
  val join=mixed.forJoin()
  assertFalse(join.hasKeyboardOrMouse())
  assertEquals(listOf("b","s","d","t","tp","g","a","v"),join.controls.map{it.id})
  assertEquals(mixed.gyro,join.gyro)
  assertFalse(defaults().first{it.kind==Kind.XBOX}.hasKeyboardOrMouse())
  // Gyro set to Mouse moves the mouse: it counts, and a join turns it off.
  val gyroMouse=defaults().first{it.kind==Kind.XBOX}.copy(gyro=GyroSetting(GyroMode.MOUSE,2f))
  assertTrue(gyroMouse.hasKeyboardOrMouse())
  assertEquals(GyroSetting(GyroMode.OFF,2f),gyroMouse.forJoin().gyro)
  assertFalse(gyroMouse.forJoin().hasKeyboardOrMouse())
 }

 @Test fun defaults_cannot_be_deleted(){
  val store=VirtualControllers(FakePrefs())
  assertEquals(listOf("default-xbox","default-ps5","default-kbm"),store.all().map{it.id})
  assertFalse(store.delete("default-ps5"))
  assertFalse(store.save(defaults()[0].copy(name="Edited")))
  assertEquals("Xbox",store.all()[0].name)
  val copy=store.duplicate("default-ps5")!!
  assertNotEquals("default-ps5",copy.id)
  assertEquals(defaults()[1].controls,copy.controls)
  assertEquals(4,store.all().size)
  assertTrue(store.delete(copy.id))
  assertEquals(3,store.all().size)
  assertNull(store.duplicate("missing"))
 }

 @Test fun per_game_default(){
  val prefs=FakePrefs()
  val store=VirtualControllers(prefs)
  store.save(mixed)
  assertNull(store.defaultFor("steam:620"))
  store.setDefault("steam:620",mixed.id)
  store.setDefault("epic:fn","default-kbm")
  assertEquals(mixed.id,VirtualControllers(prefs).defaultFor("steam:620"))
  assertEquals("default-kbm",store.defaultFor("epic:fn"))
  store.delete(mixed.id)
  assertNull(store.defaultFor("steam:620"))
  store.setDefault("epic:fn",null)
  assertNull(store.defaultFor("epic:fn"))
 }

 @Test fun defaults_are_full_and_do_not_overlap_on_a_landscape_phone(){
  val all=defaults()
  assertEquals(listOf(Kind.XBOX,Kind.PS5,Kind.KEYBOARD_MOUSE),all.map{it.kind})
  assertEquals(ControllerType.DUALSENSE,Kind.PS5.type)
  assertEquals(PadBit.SOUTH,Send.SOUTH.bit)
  assertEquals("Cross",Send.SOUTH.label(Kind.PS5))
  assertEquals("A",Send.SOUTH.label(Kind.XBOX))
  for(vc in all)for((w,h) in listOf(800f to 360f,640f to 360f,840f to 360f)){
   // The mouse area lies under the other controls by design; the rest must not overlap.
   val drawn=vc.controls.filterNot{it is Control.MouseArea}
   val rects=drawn.map{place(it,w,h)}
   for(i in rects.indices)for(j in i+1 until rects.size){
    val a=rects[i];val b=rects[j]
    assertFalse("${vc.id} ${drawn[i].id} overlaps ${drawn[j].id} on $w",
     a.left<b.right&&b.left<a.right&&a.top<b.bottom&&b.top<a.bottom)
   }
  }
  assertTrue(all[1].controls.any{it is Control.Touchpad})
  val mouse=all[2].controls.single{it is Control.MouseArea}
  for((w,h) in listOf(640f to 360f,840f to 360f))assertEquals(RectDp(w/2,0f,w,h),place(mouse,w,h))
  for(c in all[2].controls.filterNot{it is Control.MouseArea})assertTrue(c.id,place(c,640f,360f).left<320f==(c !is Control.Click&&c !is Control.Scroll))
 }

 @Test fun mouse_area_is_its_fractions_kept_on_screen(){
  val r=place(Control.MouseArea("m",0.9f,0.5f,width=0.5f,height=0.5f),800f,360f)
  assertEquals(RectDp(400f,90f,800f,270f),r)
 }

 @Test fun sensors_only_round_trip(){
  val prefs=FakePrefs()
  val motion=VirtualController("22222222-2222-2222-2222-222222222222","Motion",Kind.PS5,
   listOf(Control.Gyro("g",0.5f,0.5f,48f),Control.Accelerometer("a",0.5f,0.6f,48f),Control.Vibration("v",0.5f,0.7f,48f)),GyroSetting(GyroMode.MOTION))
  assertTrue(VirtualControllers(prefs).save(motion))
  assertEquals(motion,VirtualControllers(prefs).all().last())
  assertFalse(motion.hasKeyboardOrMouse())
 }

 @Test fun saving_keeps_entries_and_controls_it_cannot_read(){
  val prefs=FakePrefs()
  val store=VirtualControllers(prefs)
  store.save(mixed)
  val doc=JSONObject(prefs.map["all"] as String)
  val partial=JSONObject(doc.getJSONArray("controllers").getJSONObject(0).toString()).put("id","partial")
  partial.getJSONArray("controls").put(JSONObject().put("type","hologram").put("id","h"))
   .put(JSONObject(partial.getJSONArray("controls").getJSONObject(8).toString()).put("id","bad-click").put("button",7))
   .put(JSONObject(partial.getJSONArray("controls").getJSONObject(0).toString()).put("id","bad-size").put("size",-1))
  doc.getJSONArray("controllers").put(JSONObject().put("id","future").put("kind","WII")).put("not an object").put(partial)
  prefs.map["all"]=doc.toString()
  // Shown without what it cannot read, but never saved over.
  val shown=store.all().single{it.id=="partial"}
  assertEquals(every.map{it.id},shown.controls.map{it.id})
  assertFalse(store.save(shown.copy(name="Renamed")))
  // Another save writes every unread entry and control back untouched.
  assertTrue(store.save(mixed.copy(id="33333333-3333-3333-3333-333333333333")))
  assertTrue(store.delete(mixed.id))
  val after=JSONObject(prefs.map["all"] as String).getJSONArray("controllers")
  assertEquals(JSONObject().put("id","future").put("kind","WII").toString(),after.getJSONObject(0).toString())
  assertEquals("not an object",after.getString(1))
  assertEquals(partial.toString(),after.getJSONObject(2).toString())
  // The copy of a partial entry is new and complete.
  assertTrue(store.duplicate("partial")!!.controls.size==every.size)
 }

 @Test fun corrupt_or_newer_file_is_never_written(){
  val prefs=FakePrefs()
  val store=VirtualControllers(prefs)
  prefs.map["all"]="{broken"
  assertFalse(store.save(mixed))
  assertNull(store.duplicate("default-xbox"))
  assertEquals("{broken",prefs.map["all"])
  val newer=JSONObject().put("version",2).put("controllers",org.json.JSONArray()).toString()
  prefs.map["all"]=newer
  assertFalse(store.save(mixed))
  assertEquals(newer,prefs.map["all"])
  prefs.map["defaults"]="{oops"
  assertFalse(store.setDefault("steam:620","default-xbox"))
  assertEquals("{oops",prefs.map["defaults"])
 }

 @Test fun a_layout_file_round_trips_under_a_new_id(){
  val auto=mixed.copy(controls=mixed.controls+Control.Button("af",0.3f,0.7f,send=Send.R1,autoFire=true))
  val back=importLayout(exportLayout(auto).toByteArray())!!
  assertNotEquals(auto.id,back.id)
  assertEquals(auto,back.copy(id=auto.id))
  // A stored button without auto-fire keeps the old form.
  assertFalse(JSONObject(exportLayout(mixed)).getJSONObject("controller").toString().contains("auto_fire"))
 }

 @Test fun bad_layout_files_are_refused(){
  fun file(edit:(JSONObject)->Unit)=JSONObject(exportLayout(mixed)).also(edit).toString().toByteArray()
  assertNull(importLayout("{broken".toByteArray()))
  assertNull(importLayout("[]".toByteArray()))
  assertNull(importLayout(file{it.put("mygs_layout",2)}))
  assertNull(importLayout(file{it.remove("mygs_layout")}))
  assertNull(importLayout(file{it.getJSONObject("controller").put("kind","nonsense")}))
  // A control this app cannot read refuses the whole file: nothing is half imported.
  assertNull(importLayout(file{it.getJSONObject("controller").getJSONArray("controls").put(JSONObject().put("type","wheel"))}))
  assertNull(importLayout(file{it.getJSONObject("controller").getJSONArray("controls").getJSONObject(0).put("opacity",4)}))
  assertNull(importLayout(file{val c=it.getJSONObject("controller").getJSONArray("controls");c.put(c.getJSONObject(0))}))
  assertNull(importLayout(file{val c=it.getJSONObject("controller").getJSONArray("controls");repeat(LAYOUT_MAX_CONTROLS){c.put(JSONObject())}}))
  assertNull(importLayout(ByteArray(LAYOUT_FILE_MAX_BYTES+1){' '.code.toByte()}))
  assertTrue(importLayout(file{})!=null)
 }
}
