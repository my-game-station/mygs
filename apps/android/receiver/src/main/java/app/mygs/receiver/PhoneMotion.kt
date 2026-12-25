package app.mygs.receiver
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.view.Surface

/**
 * Controller frame, the one the host relay sends for a pad (SDL sensor frame, a DualSense report's frame): the phone held
 * as a handheld in landscape, screen towards the player. +X right, +Y up, +Z out of the screen towards the player.
 * Gyro is right-handed rad/s (pitch about X, yaw about Y, roll about Z); acceleration is m/s^2 and includes gravity (+Y at rest).
 * Android reports in the natural portrait frame (+X right edge, +Y top edge, +Z out of the screen), so the display rotation
 * decides which device axis is the screen's right and up. Vectors turn alike for gyro and acceleration, and Z never moves.
 * ROTATION_90 (top edge to the left):  x = -devY, y = +devX.  ROTATION_270 (top edge to the right): x = +devY, y = -devX.
 * A phone turned upside down therefore gives the same controller vector for the same physical motion.
 */
fun toControllerFrame(x:Float,y:Float,z:Float,rotation:Int):FloatArray=when(rotation){
 Surface.ROTATION_90->floatArrayOf(-y,x,z)
 Surface.ROTATION_270->floatArrayOf(y,-x,z)
 else->throw IllegalArgumentException("the phone app is landscape only: $rotation")
}

/** In place, to the host's limits (input/myinput: gyro +-40 rad/s, acceleration +-160 m/s^2); NaN and infinity become 0. */
fun clampMotion(gyro:FloatArray,accel:FloatArray){
 for((v,limit) in listOf(gyro to 40f,accel to 160f))for(i in v.indices)v[i]=if(v[i].isFinite())v[i].coerceIn(-limit,limit) else 0f
}

/** Phone gyroscope and accelerometer as controller motion: each gyro event is paired with the latest accelerometer reading and carries the gyro's timestamp. */
class PhoneMotion(private val sensors:SensorManager,private val rotation:()->Int,private val onSample:(gyro:FloatArray,accel:FloatArray,timestampNs:Long)->Unit){
 private var accel:FloatArray?=null
 private val listener=object:SensorEventListener{
  override fun onAccuracyChanged(sensor:Sensor,accuracy:Int){}
  override fun onSensorChanged(e:SensorEvent){
   val r=rotation();if(r!=Surface.ROTATION_90&&r!=Surface.ROTATION_270)return
   val v=toControllerFrame(e.values[0],e.values[1],e.values[2],r)
   if(e.sensor.type==Sensor.TYPE_ACCELEROMETER){accel=v;return}
   val a=accel?:return;val g=v;val a2=a.copyOf();clampMotion(g,a2);onSample(g,a2,e.timestamp)
  }
 }
 /** False when the phone lacks either sensor; nothing stays registered then. */
 fun start():Boolean{
  val g=sensors.getDefaultSensor(Sensor.TYPE_GYROSCOPE);val a=sensors.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)
  if(g==null||a==null)return false
  accel=null
  return sensors.registerListener(listener,g,SensorManager.SENSOR_DELAY_GAME)&&sensors.registerListener(listener,a,SensorManager.SENSOR_DELAY_GAME).also{if(!it)sensors.unregisterListener(listener)}
 }
 fun stop(){sensors.unregisterListener(listener);accel=null}
}
