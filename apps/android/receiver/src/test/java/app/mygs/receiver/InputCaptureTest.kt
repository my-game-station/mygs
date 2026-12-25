package app.mygs.receiver
import android.view.KeyEvent
import android.view.MotionEvent
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
class InputCaptureTest {
 private val all=Allowed(keyboard=true,mouse=true,buttons=true,scroll=true)
 private fun heldPad()=PadState(PadProfile(PadDevice())).apply{
  key(KeyEvent.KEYCODE_BUTTON_A,0,true);key(KeyEvent.KEYCODE_BUTTON_R1,0,true)
  axes{when(it){MotionEvent.AXIS_X->0.5f;MotionEvent.AXIS_Y->-1f;MotionEvent.AXIS_Z->0.25f;MotionEvent.AXIS_RTRIGGER->0.75f;MotionEvent.AXIS_HAT_X->1f;else->0f}}
 }
 private fun liveLane()=ControllerLane(stableIdentity("install","pad")).apply{arrive(ControllerType.XBOX,Capabilities(false,false,true));accepted(JSONObject().put("emulators",JSONArray().put(JSONArray().put(0).put("xbox"))))}

 @Test fun phone_aim_merges_only_with_the_selected_physical_pad(){
  val input=InputCapture()
  input.pads[3]=heldPad().apply{right[0]=0.25f;right[1]=-0.75f}
  input.pads[4]=heldPad().apply{right[0]=-0.25f;right[1]=0f}
  input.aim=3 to VirtualPad().apply{
   rightStick[0]=0.5f;rightStick[1]=-0.5f
   gyro=floatArrayOf(1f,2f,3f);acceleration=floatArrayOf(4f,5f,6f);motionTimestampNs=10L
  }
  val single=input.snapshot().getJSONObject("controller")
  assertEquals("[0.75,-1]",single.getJSONArray("right_stick").toString())
  assertEquals("[1,2,3]",single.getJSONArray("gyro").toString())
  assertEquals("[4,5,6]",single.getJSONArray("acceleration").toString())
  assertEquals(10L,single.getLong("motion_timestamp_ns"))

  input.slots=PadSlots(0){stableIdentity(it,"pad")}.apply{
   for(id in 3..4){
    val lane=assign(id,"pad$id")!!
    lane.arrive(ControllerType.XBOX,Capabilities(false,false,true))
    accepted(lane.slot,lane.generation,JSONObject().put("ok",true)
     .put("emulators",JSONArray().put(JSONArray().put(lane.slot).put("xbox"))))
   }
  }
  fun seated(slot:Int)=input.snapshot().getJSONArray("controllers").getJSONObject(slot).getJSONObject("state")
  assertEquals(single.getJSONArray("right_stick").toString(),seated(0).getJSONArray("right_stick").toString())
  assertEquals(10L,seated(0).getLong("motion_timestamp_ns"))
  val other=seated(1)
  assertEquals("[-0.25,0]",other.getJSONArray("right_stick").toString())
  assertTrue(other.isNull("gyro"))
  assertTrue(other.isNull("acceleration"))
  assertFalse(other.has("motion_timestamp_ns"))

  input.padMotion(3,MotionSample(floatArrayOf(0f,0f,0f),floatArrayOf(0f,9f,0f),5L))
  val physical=seated(0)
  assertEquals("[0,0,0]",physical.getJSONArray("gyro").toString())
  assertEquals("[0,9,0]",physical.getJSONArray("acceleration").toString())
  assertEquals(5L,physical.getLong("motion_timestamp_ns"))
 }

 @Test fun sony_and_microsoft_ids_map_to_their_types(){
  assertEquals(ControllerType.DUALSENSE,controllerTypeOf(0x054c,0x0ce6))
  assertEquals(ControllerType.DUALSENSE_EDGE,controllerTypeOf(0x054c,0x0df2))
  assertEquals(ControllerType.DUALSHOCK4,controllerTypeOf(0x054c,0x09cc))
  assertEquals(ControllerType.XBOX,controllerTypeOf(0x045e,0x0b13))
  assertEquals(ControllerType.SWITCH_PRO,controllerTypeOf(0x057e,0x2009))
  assertEquals(ControllerType.GENERIC,controllerTypeOf(0x057e,0x2006))
  assertEquals(ControllerType.GENERIC,controllerTypeOf(0x2dc8,0x6001))
 }
 @Test fun typed_text_rides_along_for_a_moment_and_only_to_a_host_that_types(){
  val input=InputCapture();input.allowed=all
  input.typeText("Hi",now=0);input.typeText(" 😀",now=0)
  assertFalse(input.snapshot().has("text"))
  input.textSupported=true
  val text=input.snapshot().getJSONObject("text")
  assertEquals(4,text.getLong("end"));assertEquals("Hi 😀",text.getString("chars"))
  // Repeated, not consumed: a lost packet only delays it.
  assertEquals("Hi 😀",input.snapshot().getJSONObject("text").getString("chars"))
  input.allowed=all.copy(keyboard=false);assertFalse(input.snapshot().has("text"))
  assertNull(input.textJson(InputCapture.TEXT_REPEAT_MS+1))
  input.typeText("x".repeat(InputCapture.TEXT_WINDOW+10),now=0)
  val window=input.textJson(0)!!
  assertEquals(InputCapture.TEXT_WINDOW,window.getString("chars").length);assertEquals((4+InputCapture.TEXT_WINDOW+10).toLong(),window.getLong("end"))
 }
 @Test fun keys_are_stripped_without_keyboard(){
  val input=InputCapture();input.allowed=all.copy(keyboard=false);input.virtualKey(30,true)
  assertEquals(0,input.snapshot().getJSONArray("keyboard_keys").length())
  input.allowed=all;assertEquals(30,input.snapshot().getJSONArray("keyboard_keys").getInt(0))
  input.virtualKey(30,false);assertEquals(0,input.snapshot().getJSONArray("keyboard_keys").length())
 }
 @Test fun clicks_stripped_without_buttons(){
  val input=InputCapture();input.allowed=all.copy(buttons=false,scroll=false,mouse=false)
  input.virtualMouseButtons(1);input.virtualScroll(0,2);input.virtualMouse(5,5)
  val s=input.snapshot()
  assertEquals(0,s.getInt("mouse_buttons"));assertEquals("[0,0]",s.getJSONArray("mouse_scroll").toString());assertEquals("[0,0]",s.getJSONArray("mouse_delta").toString())
  input.allowed=all;input.virtualScroll(0,2);input.virtualMouse(5,-5)
  val t=input.snapshot();assertEquals(1,t.getInt("mouse_buttons"));assertEquals("[0,2]",t.getJSONArray("mouse_scroll").toString());assertEquals("[5,-5]",t.getJSONArray("mouse_delta").toString())
  assertEquals("[0,0]",input.snapshot().getJSONArray("mouse_delta").toString())
 }
 @Test fun smooth_scroll_keeps_fractions_and_totals_hi_res(){
  val input=InputCapture();input.allowed=all;input.inputV2Supported=true
  input.wheel(0f,0.25f);val a=input.snapshot()
  assertEquals("[0,0]",a.getJSONArray("mouse_scroll").toString());assertEquals("[0,30]",a.getJSONArray("scroll_total").toString())
  input.wheel(-0.5f,0.75f);val b=input.snapshot()
  assertEquals("[0,1]",b.getJSONArray("mouse_scroll").toString());assertEquals("[-60,120]",b.getJSONArray("scroll_total").toString())
  input.virtualScroll(0,-1);assertEquals("[-60,0]",input.snapshot().getJSONArray("scroll_total").toString())
  input.allowed=all.copy(scroll=false);assertFalse(input.snapshot().has("scroll_total"))
 }
 @Test fun virtual_source_ignores_physical_pads(){
  val input=InputCapture();input.pads[3]=heldPad()
  val pad=VirtualPad().apply{buttons=1 shl PadBit.NORTH;leftStick[0]=-0.5f;touchpad=listOf(TouchPoint(0.25f,0.5f))}
  input.source=Source.Virtual(pad)
  val c=input.snapshot().getJSONObject("controller")
  assertEquals(1 shl PadBit.NORTH,c.getInt("buttons"));assertEquals("[-0.5,0]",c.getJSONArray("left_stick").toString());assertEquals("[0,0]",c.getJSONArray("triggers").toString())
  val t=c.getJSONArray("touchpad").getJSONObject(0)
  assertEquals(0,t.getInt("id"));assertEquals(0.25,t.getDouble("x"),1e-6);assertEquals(0.5,t.getDouble("y"),1e-6);assertEquals(1.0,t.getDouble("pressure"),1e-6)
  val lane=liveLane();val s=input.snapshot(lane)
  assertEquals(0,s.getJSONObject("controller").getInt("buttons"))
  assertEquals(1 shl PadBit.NORTH,s.getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
  input.source=Source.Physical(3)
  assertEquals(4129,input.snapshot(lane).getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
 }
 @Test fun a_physical_join_sends_only_its_selected_pad(){
  val input=InputCapture();input.pads[3]=heldPad()
  input.pads[4]=input.newPad(PadDevice()).apply{key(KeyEvent.KEYCODE_BUTTON_B,0,true)}
  val lane=liveLane()
  input.source=Source.Physical(3)
  assertEquals(4129,input.snapshot(lane).getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
  input.source=Source.Physical(4)
  assertEquals(1 shl PadBit.EAST,input.snapshot(lane).getJSONArray("controllers").getJSONObject(0).getJSONObject("state").getInt("buttons"))
 }
 @Test fun swap_face_buttons_swaps_a_b_and_x_y_of_the_attached_pads_only(){
  val input=InputCapture();input.pads[3]=heldPad()
  fun buttons()=input.snapshot().getJSONObject("controller").getInt("buttons")
  assertEquals(1 shl PadBit.SOUTH,buttons() and 3)
  input.swapFaceButtons=true;assertEquals(1 shl PadBit.EAST,buttons() and 3)
  // X becomes Y as well.
  input.pads[3]!!.key(KeyEvent.KEYCODE_BUTTON_X,0,true);assertEquals((1 shl PadBit.EAST) or (1 shl PadBit.NORTH),buttons() and 15)
  // The on-screen controller sends what its buttons say.
  input.source=Source.Virtual(VirtualPad().apply{buttons=1 shl PadBit.SOUTH});assertEquals(1 shl PadBit.SOUTH,buttons())
 }
 @Test fun a_tap_shorter_than_one_snapshot_stays_in_two(){
  val input=InputCapture();input.allowed=all
  input.virtualKey(30,true);input.virtualKey(30,false)
  input.virtualMouseButtons(1);input.virtualMouseButtons(0)
  fun keys()=input.snapshot().let{it.getJSONArray("keyboard_keys").length() to it.getInt("mouse_buttons")}
  assertEquals(1 to 1,keys());assertEquals(1 to 1,keys());assertEquals(0 to 0,keys())
 }
 @Test fun swap_mouse_buttons_and_reverse_scroll_apply_where_input_is_sampled(){
  assertEquals(0b10110,mouseOptions(0b10101,true));assertEquals(0b10101,mouseOptions(0b10101,false))
  val input=InputCapture();input.allowed=all;input.swapMouseButtons=true;input.reverseScroll=true
  input.virtualMouseButtons(1);input.virtualScroll(2,-3)
  val s=input.snapshot()
  assertEquals(2,s.getInt("mouse_buttons"));assertEquals("[-2,3]",s.getJSONArray("mouse_scroll").toString())
 }
 @Test fun fine_scroll_totals_go_only_to_an_input_v2_host_and_old_hosts_keep_notches(){
  val input=InputCapture();input.allowed=all
  input.virtualScroll(0,2);assertFalse(input.snapshot().has("scroll_total"))
  input.inputV2Supported=true;input.reverseScroll=true
  input.virtualScroll(1,2);val s=input.snapshot()
  assertEquals("[-1,-2]",s.getJSONArray("mouse_scroll").toString());assertEquals("[-120,-240]",s.getJSONArray("scroll_total").toString())
  // A quiet snapshot repeats the running total; the host takes only the difference.
  assertEquals("[-120,-240]",input.snapshot().getJSONArray("scroll_total").toString())
  assertFalse(input.snapshot().has("pointer"))
 }
 @Test fun the_stick_deadzone_replaces_the_devices_own(){
  fun left(input:InputCapture,x:Float):String{input.pads[3]=input.newPad(PadDevice(flat=0.15f)).apply{axes{if(it==MotionEvent.AXIS_X)x else 0f}};return input.snapshot().getJSONObject("controller").getJSONArray("left_stick").toString()}
  // The TV keeps the device's 0.15; the phone's 20% zeroes a 0.15 push, and its 5% lets a 0.12 one through.
  assertEquals("[0,0]",left(InputCapture(),0.12f))
  assertEquals("[0,0]",left(InputCapture().apply{deadZone=0.2f},0.15f))
  assertEquals("[0.12,0]",left(InputCapture().apply{deadZone=0.05f},0.12f))
 }
 @Test fun motion_fields_are_all_or_nothing(){
  val input=InputCapture();val pad=VirtualPad();input.source=Source.Virtual(pad)
  pad.gyro=floatArrayOf(1f,2f,3f)
  var c=input.snapshot().getJSONObject("controller")
  assertTrue(c.isNull("gyro"));assertTrue(c.isNull("acceleration"));assertFalse(c.has("motion_timestamp_ns"));assertFalse(c.has("motion_frame"))
  pad.acceleration=floatArrayOf(0f,9.8f,0f);pad.motionTimestampNs=5L
  c=input.snapshot().getJSONObject("controller")
  assertEquals(3,c.getJSONArray("gyro").length());assertEquals(3,c.getJSONArray("acceleration").length());assertEquals(5L,c.getLong("motion_timestamp_ns"));assertEquals("controller",c.getString("motion_frame"))
  pad.neutral();c=input.snapshot().getJSONObject("controller")
  assertTrue(c.isNull("gyro"));assertFalse(c.has("motion_frame"));assertEquals(0,c.getInt("buttons"))
 }
 @Test fun legacy_snapshot_unchanged_without_lane(){
  // Captured from InputCapture.snapshot() before the controller lane existed (same pad, key, mouse and scroll state), plus the running totals every host takes.
  val before="""{"mouse_buttons":1,"touches":[],"controller":{"dpad":[1,0],"acceleration":null,"buttons":4129,"touchpad":[],"left_stick":[0.5,-1],"right_stick":[0.25,0],"triggers":[0,0.75],"gyro":null},"motion_total":[3,-4,0,1],"mouse_delta":[3,-4],"keyboard_keys":[30],"mouse_scroll":[0,1]}"""
  val input=InputCapture();input.allowed=all;input.pads[7]=heldPad()
  input.virtualKey(30,true);input.virtualMouse(3,-4);input.virtualScroll(0,1);input.virtualMouseButtons(1)
  // The hi-res total goes only to a host that lists `input-v2`.
  assertEquals(before,input.snapshot().toString())
 }
 @Test fun allowed_comes_from_the_host_reply(){
  assertEquals(Allowed(false,false,false,false),InputCapture().allowed)
  assertEquals(Allowed(keyboard=true,mouse=true,buttons=false,scroll=true),Allowed.from(JSONObject("""{"keyboard":true,"relative_mouse":true,"mouse_buttons":false,"scroll":true}""")))
  assertEquals(Allowed(false,false,false,false),Allowed.from(null))
 }
 @Test fun at_most_128_keys_go_out(){
  val input=InputCapture().apply{allowed=all;for(k in 1..200)virtualKey(k,true)}
  assertEquals(128,input.snapshot().getJSONArray("keyboard_keys").length())
 }
 @Test fun aRemoteLeavingKeepsTheButtonsHeldOnTheVirtualDevicesController(){
  val input=InputCapture();input.pads[-1]=heldPad();input.virtualOwner=5
  val held=input.pads.getValue(-1).buttons;assertTrue(held!=0)
  input.deviceRemoved(9);assertEquals(held,input.pads[-1]?.buttons)
  input.deviceRemoved(5);assertNull(input.pads[-1])
  // Unknown owner: any removal lets go, as before.
  input.pads[-1]=heldPad();input.deviceRemoved(9);assertNull(input.pads[-1])
 }
 @Test fun a_shortcut_chord_must_come_from_one_pad(){
  val input=InputCapture()
  val start=KeyEvent.KEYCODE_BUTTON_START
  val select=KeyEvent.KEYCODE_BUTTON_SELECT
  input.pads[1]=input.newPad(PadDevice()).apply{key(start,0,true)}
  input.pads[2]=input.newPad(PadDevice()).apply{key(select,0,true)}
  val chord=(1 shl PadBit.START) or (1 shl PadBit.SELECT)
  assertFalse(input.anyPadHolds(chord))
  input.pads.getValue(1).key(select,0,true)
  assertTrue(input.anyPadHolds(chord))
 }
 /** A second controller arriving re-describes the virtual device's pad: one cached for a lone DualSense must not rename an Xbox pad's keys. */
 @Test fun aControllerArrivingReDescribesTheVirtualDevicesPad(){
  val input=InputCapture();input.pads[-1]=heldPad();input.virtualOwner=5;input.menuPads[-1]=heldPad()
  input.deviceAdded()
  // The screens forget the virtual device's pad; the stream keeps what is held.
  assertNull(input.menuPads[-1]);assertTrue(input.pads[-1]!!.buttons!=0);assertEquals(5,input.virtualOwner)
 }

 @Test fun a_captured_mouse_counts_every_sample_of_a_batched_event(){
  val past=floatArrayOf(3f,4f,-1f)
  assertEquals(8f,batched(3,past::get,2f),0f)
  assertEquals("nothing batched",2f,batched(0,past::get,2f),0f)
 }

 @Test fun motion_and_scroll_go_out_as_running_totals_too(){
  val input=InputCapture().apply{allowed=all}
  input.virtualMouse(5,-2);input.virtualScroll(0,1)
  assertEquals("[5,-2,0,1]",input.snapshot().getJSONArray("motion_total").toString())
  // This packet may be lost: the next one still tells the whole way.
  input.virtualMouse(1,0);assertEquals("[6,-2,0,1]",input.snapshot().getJSONArray("motion_total").toString())
  input.clear();assertEquals("a clear is no motion back","[6,-2,0,1]",input.snapshot().getJSONArray("motion_total").toString())
  input.reverseScroll=true;input.virtualScroll(0,1);assertEquals("[6,-2,0,0]",input.snapshot().getJSONArray("motion_total").toString())
  // Only what this device may do counts, and a controller-only view sends none.
  input.allowed=Allowed(keyboard=false,mouse=false,buttons=false,scroll=true);input.virtualMouse(9,9)
  assertEquals("[6,-2,0,0]",input.snapshot().getJSONArray("motion_total").toString())
  input.allowed=Allowed();input.virtualMouse(9,9);assertFalse(input.snapshot().has("motion_total"))
 }
}
