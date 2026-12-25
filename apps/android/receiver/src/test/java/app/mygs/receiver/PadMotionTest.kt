package app.mygs.receiver
import org.junit.Assert.*
import org.junit.Test
class PadMotionTest {
 @Test fun known_families_pass_their_axes_through_in_si_units_and_others_send_none(){
  // Android already reports rad/s and m/s^2; the Sony and Switch Pro drivers report in the controller frame.
  for(t in listOf(ControllerType.DUALSENSE,ControllerType.DUALSENSE_EDGE,ControllerType.DUALSHOCK4,ControllerType.SWITCH_PRO))
   assertArrayEquals(t.name,floatArrayOf(1.5f,-0.25f,9.81f),padMotionAxes(t,1.5f,-0.25f,9.81f),0f)
  assertNull(padMotionAxes(ControllerType.GENERIC,1f,2f,3f));assertNull(padMotionAxes(ControllerType.XBOX,1f,2f,3f))
 }
 @Test fun each_pads_motion_reaches_only_its_own_snapshot(){
  val input=InputCapture();input.pads[3]=input.newPad(PadDevice());input.pads[4]=input.newPad(PadDevice())
  input.source=Source.Physical(9)
  input.padMotion(9,MotionSample(floatArrayOf(1f,1f,1f),floatArrayOf(0f,9.8f,0f),5L))
  assertTrue("no pad 9: dropped",input.snapshot().getJSONObject("controller").isNull("gyro"))
  input.padMotion(3,MotionSample(floatArrayOf(100f,-2f,0.5f),floatArrayOf(0f,9.8f,0f),10L))
  input.padMotion(4,MotionSample(floatArrayOf(0f,0f,0f),floatArrayOf(0f,-9.8f,0f),7L))
  input.source=Source.Physical(3)
  val c=input.snapshot().getJSONObject("controller")
  assertEquals(40.0,c.getJSONArray("gyro").getDouble(0),1e-6);assertEquals(-2.0,c.getJSONArray("gyro").getDouble(1),1e-6)
  assertEquals(9.8,c.getJSONArray("acceleration").getDouble(1),1e-4);assertEquals(10L,c.getLong("motion_timestamp_ns"))
  assertEquals("controller",c.getString("motion_frame"))
  input.source=Source.Physical(4)
  val other=input.snapshot().getJSONObject("controller")
  assertEquals(-9.8,other.getJSONArray("acceleration").getDouble(1),1e-4)
  assertEquals(7L,other.getLong("motion_timestamp_ns"))
 }
 @Test fun two_fingers_keep_their_contacts_and_a_third_waits(){
  val t=TouchpadContacts()
  fun at(ids:IntArray,xs:FloatArray,lifting:Int=-1)=t.update(ids,xs,FloatArray(ids.size){500f},lifting,0f,1000f,0f,1000f)
  assertEquals(listOf(TouchPoint(0.25f,0.5f,0)),at(intArrayOf(0),floatArrayOf(250f)))
  assertEquals(listOf(TouchPoint(0.25f,0.5f,0),TouchPoint(1f,0.5f,1)),at(intArrayOf(0,1),floatArrayOf(250f,2000f)))
  // A third finger has no contact while both are held.
  assertEquals(2,at(intArrayOf(0,1,2),floatArrayOf(250f,750f,100f)).size)
  // The first lifts: the second keeps contact 1 and the third takes contact 0.
  assertEquals(listOf(TouchPoint(0.75f,0.5f,1)),at(intArrayOf(0,1,2),floatArrayOf(250f,750f,100f),lifting=0).filter{it.id==1})
  assertEquals(listOf(TouchPoint(0.1f,0.5f,0),TouchPoint(0.75f,0.5f,1)),at(intArrayOf(1,2),floatArrayOf(750f,100f)))
  t.clear();assertEquals(listOf(TouchPoint(0f,0.5f,0)),at(intArrayOf(7),floatArrayOf(-5f)))
 }
 @Test fun contacts_go_out_with_their_own_ids(){
  val c=controllerJson(0,FloatArray(2),FloatArray(2),FloatArray(2),IntArray(2),touchpad=listOf(TouchPoint(0.5f,0.5f,1)))
  assertEquals(1,c.getJSONArray("touchpad").getJSONObject(0).getInt("id"))
 }
}
