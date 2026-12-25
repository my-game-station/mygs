package app.mygs.receiver
import android.view.Surface
import org.junit.Assert.*
import org.junit.Test
class PhoneMotionTest {
 private fun assertAxes(expected:FloatArray,actual:FloatArray){assertArrayEquals(expected,actual,1e-6f)}
 @Test fun rotation_270_mirrors_rotation_90(){
  // Turning the phone left about the screen's up axis is +yaw in the controller frame. It is +X in the device frame at ROTATION_90 and -X when the phone is upside down.
  assertAxes(floatArrayOf(0f,2f,0f),toControllerFrame(2f,0f,0f,Surface.ROTATION_90))
  assertAxes(floatArrayOf(0f,2f,0f),toControllerFrame(-2f,0f,0f,Surface.ROTATION_270))
  // Roll about the screen's right axis: device -Y at 90, +Y at 270.
  assertAxes(floatArrayOf(3f,0f,0f),toControllerFrame(0f,-3f,0f,Surface.ROTATION_90))
  assertAxes(floatArrayOf(3f,0f,0f),toControllerFrame(0f,3f,0f,Surface.ROTATION_270))
  // Z is out of the screen in both.
  assertAxes(floatArrayOf(0f,0f,5f),toControllerFrame(0f,0f,5f,Surface.ROTATION_90))
  assertAxes(floatArrayOf(0f,0f,5f),toControllerFrame(0f,0f,5f,Surface.ROTATION_270))
  // Gravity (accelerometer reads +9.81 along the up axis): same controller vector in both landscapes.
  assertAxes(floatArrayOf(0f,9.81f,0f),toControllerFrame(9.81f,0f,0f,Surface.ROTATION_90))
  assertAxes(floatArrayOf(0f,9.81f,0f),toControllerFrame(-9.81f,0f,0f,Surface.ROTATION_270))
 }
 @Test fun clamps_and_zeroes_non_finite(){
  val gyro=floatArrayOf(100f,-100f,Float.NaN);val accel=floatArrayOf(500f,Float.POSITIVE_INFINITY,-500f)
  clampMotion(gyro,accel)
  assertArrayEquals(floatArrayOf(40f,-40f,0f),gyro,0f);assertArrayEquals(floatArrayOf(160f,0f,-160f),accel,0f)
 }
 @Test fun units_are_rad_per_second(){
  val v=toControllerFrame(0f,1f,0f,Surface.ROTATION_270);assertEquals(1f,v[0],0f)
  val g=floatArrayOf(1f,-1f,1f);val a=floatArrayOf(9.81f,0f,0f);clampMotion(g,a)
  assertArrayEquals(floatArrayOf(1f,-1f,1f),g,0f);assertEquals(9.81f,a[0],0f)
 }
}
