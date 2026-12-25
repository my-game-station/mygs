package app.mygs.receiver
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
class PadSlotsTest {
 private val caps=Capabilities(false,false,true)
 private fun slots(first:Int=0)=PadSlots(first){stableIdentity(it,"pad")}
 private fun seat(p:PadSlots,id:Int,key:String):ControllerLane {
  val lane=p.assign(id,key)!!
  val slot=lane.arrive(ControllerType.XBOX,caps).getJSONArray("arrivals").getJSONObject(0).getInt("slot")
  p.accepted(slot,lane.generation,JSONObject().put("ok",true).put("emulators",JSONArray().put(JSONArray().put(slot).put("xbox"))))
  return lane
 }
 @Test fun pads_take_the_lowest_free_slots_up_to_four(){
  val p=slots()
  assertEquals(listOf(0,1,2,3),(1..4).map{p.assign(it,"pad$it")!!.slot})
  assertNull(p.assign(5,"pad5"))
  assertEquals(1,p.assign(2,"pad2")!!.slot)
  val phone=slots(1);assertEquals(listOf(1,2,3),(1..3).map{phone.assign(it,"pad$it")!!.slot})
 }
 @Test fun a_touch_handoff_keeps_the_slots_generation_increasing(){
  val p=slots()
  val touch=ControllerLane(stableIdentity("install","touch"))
  touch.arrive(ControllerType.XBOX,caps,p.nextGeneration(0));touch.leave()
  val pad=seat(p,1,"pad")
  assertEquals(touch.slot,pad.slot)
  assertTrue(pad.generation>touch.generation)
 }
 @Test fun reserving_player_one_moves_only_its_pad_and_restores_it_for_its_descriptor(){
  val p=slots()
  val first=seat(p,1,"first");val second=seat(p,2,"second")
  assertEquals(0,p.setFirstSlot(1))
  assertEquals(2,first.slot);assertFalse(first.live)
  assertEquals(1,second.slot);assertTrue(second.live)
  p.gone(1)
  p.setFirstSlot(0)
  assertSame(first,p.assign(3,"first"));assertEquals(0,first.slot)
  assertEquals(1,second.slot)
 }
 @Test fun a_new_first_phone_pad_takes_player_one_after_the_old_one_leaves(){
  val p=PadSlots(0,phone=true){stableIdentity(it,"pad")}
  seat(p,1,"old");p.gone(1)
  assertEquals(0,p.assign(2,"new")!!.slot)
 }
 @Test fun a_host_listing_input_v2_takes_sixteen_slots(){
  val p=slots();p.max=MAX_SLOTS
  assertEquals((0 until 16).toList(),(1..16).map{p.assign(it,"pad$it")!!.slot})
  assertNull(p.assign(17,"pad17"))
  val old=slots();assertEquals(LEGACY_SLOTS,old.max)
 }
 @Test fun a_reconnected_pad_keeps_its_slot_and_arrives_again(){
  val p=slots();seat(p,10,"a");val b=seat(p,11,"b")
  assertEquals(1,p.gone(11))
  assertEquals(2,p.assign(12,"c")!!.slot) // a new pad leaves b's slot while another is free
  val back=p.assign(20,"b")!!
  assertSame(b,back);assertEquals(1,back.slot)
  assertTrue(p.ask(back));assertFalse(p.ask(back))
  // Not played until its new arrival is answered.
  assertEquals(0,p.states{JSONObject()}.let{a->(0 until a.length()).count{a.getJSONObject(it).getInt("slot")==1}})
 }
 @Test fun every_slot_taken_lets_a_new_pad_have_an_absent_ones(){
  val p=slots();(1..4).forEach{p.assign(it,"pad$it")}
  val previous=p.assign(2,"pad2")!!
  previous.arrive(ControllerType.XBOX,caps)
  p.gone(2)
  val replacement=p.assign(9,"new")!!
  assertEquals(1,replacement.slot)
  replacement.arrive(ControllerType.XBOX,caps)
  assertTrue(replacement.generation>previous.generation)
  val reply=JSONObject("""{"ok":true,"emulators":[[1,"xbox"]]}""")
  p.accepted(1,previous.generation,reply)
  assertFalse(replacement.live)
  p.accepted(1,replacement.generation,reply)
  assertTrue(replacement.live)
  assertFalse(p.acceptsFeedback(1,previous.generation))
  assertNull(p.assign(10,"pad2"))
 }
 @Test fun each_seated_pad_has_its_own_state(){
  val p=slots();seat(p,1,"a");seat(p,2,"b");p.assign(3,"c")
  val out=p.states{JSONObject().put("buttons",it)}
  assertEquals(2,out.length())
  val bySlot=(0 until out.length()).associate{out.getJSONObject(it).getInt("slot") to out.getJSONObject(it).getJSONObject("state").getInt("buttons")}
  assertEquals(mapOf(0 to 1,1 to 2),bySlot)
 }
 @Test fun snapshot_sends_independent_states_for_android_and_usb_driver_pads(){
  val input=InputCapture()
  val a=PadState(PadProfile(PadDevice())).apply{key(android.view.KeyEvent.KEYCODE_BUTTON_A,0,true)}
  val b=PadState(PadProfile(PadDevice())).apply{key(android.view.KeyEvent.KEYCODE_BUTTON_B,0,true)}
  input.pads[1]=a;input.pads[-1002]=b
  val p=slots();seat(p,1,"a");seat(p,-1002,"usb:b");input.slots=p
  val s=input.snapshot()
  assertEquals(0,s.getJSONObject("controller").getInt("buttons"))
  val c=s.getJSONArray("controllers")
  val bySlot=(0 until c.length()).associate{c.getJSONObject(it).getInt("slot") to c.getJSONObject(it).getJSONObject("state").getInt("buttons")}
  assertEquals(mapOf(0 to a.buttons,1 to b.buttons),bySlot)
  assertEquals(2,neutralState(null,p).getJSONArray("controllers").length())
 }
 @Test fun pad_battery_goes_out_only_to_an_input_v2_host(){
  val input=InputCapture()
  input.pads[1]=PadState(PadProfile(PadDevice()));input.pads[2]=PadState(PadProfile(PadDevice()))
  var reads=0
  input.batteries=PadBatteries{id->reads++;JSONObject().put("percent",id*10).put("charging",id==2)}
  val p=slots();seat(p,2,"b");input.slots=p
  fun battery(s:JSONObject)=s.getJSONArray("controllers").getJSONObject(0).getJSONObject("state").optJSONObject("battery")
  var s=input.snapshot()
  assertNull(battery(s));assertFalse(s.getJSONObject("controller").has("battery"))
  input.inputV2Supported=true
  s=input.snapshot()
  assertEquals(20,battery(s)!!.getInt("percent"));assertTrue(battery(s)!!.getBoolean("charging"))
  // Pad 1 has no seat and contributes no input or battery.
  assertFalse(s.getJSONObject("controller").has("battery"))
  input.snapshot();assertEquals(1,reads) // cached between reads
  // With no pad seated, the stream still sends no legacy controller.
  p.gone(2);input.pads.remove(2)
  assertFalse(input.snapshot().getJSONObject("controller").has("battery"))
 }
 /** The host refuses a packet whose `controller` is not default beside `controllers[]` (InputState::validate). */
 @Test fun unseated_pads_never_play_in_another_slot(){
  val input=InputCapture()
  val xbox=PadState(PadProfile(PadDevice())).apply{key(android.view.KeyEvent.KEYCODE_BUTTON_A,0,true)}
  val sony=PadState(PadProfile(PadDevice(vendor=0x054c)))
  // The TV's virtual device (id -1) and a pad past the last slot never take a seat.
  val virtual=PadState(PadProfile(PadDevice())).apply{key(android.view.KeyEvent.KEYCODE_BUTTON_B,0,true)}
  input.pads[1]=xbox;input.pads[2]=sony;input.pads[-1]=virtual;input.pads[3]=virtual
  input.touchpads[2]=InputCapture.SonyTouchpad().apply{click=true}
  val p=slots();seat(p,1,"a");seat(p,2,"b");input.slots=p
  fun states(s:JSONObject)=s.getJSONArray("controllers").let{c->(0 until c.length()).associate{c.getJSONObject(it).getInt("slot") to c.getJSONObject(it).getJSONObject("state")}}
  val s=input.snapshot()
  assertEquals(controllerJson(0,FloatArray(2),FloatArray(2),FloatArray(2),IntArray(2)).toString(),s.getJSONObject("controller").toString())
  assertEquals(xbox.buttons,states(s).getValue(0).getInt("buttons"))
  // The touchpad click is the Sony pad's, not the first seat's.
  assertEquals(1 shl PadBit.TOUCHPAD,states(s).getValue(1).getInt("buttons"))
  // Until the host seats the pads again, there is no controller input.
  p.reattached()
  val before=input.snapshot()
  assertEquals(0,before.getJSONArray("controllers").length())
  assertEquals(0,before.getJSONObject("controller").getInt("buttons"))
 }
 @Test fun identical_descriptors_still_have_distinct_slots_and_identities(){
  val p=slots()
  val first=p.assign(1,"same")!!
  val second=p.assign(2,"same")!!
  fun identity(lane:ControllerLane)=lane.arrive(ControllerType.XBOX,caps)
   .getJSONArray("arrivals").getJSONObject(0).getString("identity")
  assertEquals(listOf(0,1),listOf(first.slot,second.slot))
  assertNotEquals(identity(first),identity(second))
  assertEquals(0,p.gone(1))
  assertSame(first,p.assign(3,"same"))
  assertSame(second,p.assign(2,"same"))
 }
}
