package app.mygs.receiver
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.InputDevice

/** One sample of a pad's own motion: gyro rad/s and acceleration m/s^2 (with gravity) in the controller frame. */
class MotionSample(val gyro:FloatArray,val accel:FloatArray,val timestampNs:Long)

/**
 * A pad's own sensor reading in the controller frame ([toControllerFrame]'s frame, SDL's), or null for a family whose frame is
 * not known. Units need no conversion: Android's input sensors already scale the driver's evdev resolution to rad/s and m/s^2.
 * Axes per family, from the Linux driver Android reads (behaviour only, nothing copied):
 * DualSense, DualSense Edge, DualShock 4 (hid-playstation, hid-sony): x, y, z as the pad's report, which is the controller frame.
 * Switch Pro (hid-nintendo): assumed to report in the same frame as the Sony drivers, so x, y, z as well.
 * shortcut: every row is unmeasured, the Switch Pro row most of all; check each family on a real pad and fix its row here.
 */
fun padMotionAxes(type:ControllerType,x:Float,y:Float,z:Float):FloatArray?=when(type){
 ControllerType.DUALSENSE,ControllerType.DUALSENSE_EDGE,ControllerType.DUALSHOCK4,ControllerType.SWITCH_PRO->floatArrayOf(x,y,z)
 else->null
}

/** Gyro and accelerometer listeners on each attached pad's own sensors (Android 12 and later), one pair per pad until it detaches. */
class PadSensors(private val onSample:(deviceId:Int,sample:MotionSample)->Unit){
 // A pad that could not be listened to stays here as null so it is not tried on every event.
 private val attached=HashMap<Int,Pair<android.hardware.SensorManager,SensorEventListener>?>()
 private val main=Handler(Looper.getMainLooper())
 /** Starts listening to [device]'s sensors once; nothing when it has none or its family's axes are unknown. Main thread. */
 fun attach(device:InputDevice){
  val id=device.id
  if(Build.VERSION.SDK_INT<31||id<0||device.isVirtual||attached.containsKey(id))return
  attached[id]=null
  val type=controllerTypeOf(device.vendorId,device.productId)
  if(padMotionAxes(type,0f,0f,0f)==null)return
  val m=device.sensorManager
  val g=m.getDefaultSensor(Sensor.TYPE_GYROSCOPE)?:return;val a=m.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)?:return
  val l=object:SensorEventListener{
   var accel:FloatArray?=null
   override fun onAccuracyChanged(sensor:Sensor,accuracy:Int){}
   override fun onSensorChanged(e:SensorEvent){
    val v=padMotionAxes(type,e.values[0],e.values[1],e.values[2])?:return
    if(e.sensor.type==Sensor.TYPE_ACCELEROMETER){accel=v;return}
    val acc=accel?:return
    onSample(id,MotionSample(v,acc.copyOf(),e.timestamp))
   }
  }
  if(m.registerListener(l,g,android.hardware.SensorManager.SENSOR_DELAY_GAME,main)&&m.registerListener(l,a,android.hardware.SensorManager.SENSOR_DELAY_GAME,main))attached[id]=m to l
  else m.unregisterListener(l)
 }
 fun detach(id:Int){attached.remove(id)?.let{(m,l)->m.unregisterListener(l)}}
 fun close(){attached.keys.toList().forEach(::detach)}
}

/**
 * Up to two fingers on a pad's touchpad as controller contacts 0 and 1: a finger keeps its contact until it lifts, and a third
 * finger is left out until one is free. Positions are raw and normalized by the touchpad's range to 0..1.
 */
class TouchpadContacts {
 private val held=IntArray(2){-1}
 /** [ids], [xs], [ys]: the event's pointers; [lifting]: the pointer leaving in this event, or -1. */
 fun update(ids:IntArray,xs:FloatArray,ys:FloatArray,lifting:Int,minX:Float,maxX:Float,minY:Float,maxY:Float):List<TouchPoint>{
  val live=ids.filter{it!=lifting}
  for(s in held.indices)if(held[s] !in live)held[s]=-1
  for(id in live)if(id !in held){val free=held.indexOf(-1);if(free>=0)held[free]=id}
  fun norm(v:Float,min:Float,max:Float)=if(max>min&&v.isFinite())((v-min)/(max-min)).coerceIn(0f,1f) else 0f
  return held.indices.mapNotNull{s->val i=ids.indexOf(held[s]);if(held[s]<0||i<0)null else TouchPoint(norm(xs[i],minX,maxX),norm(ys[i],minY,maxY),s)}
 }
 fun clear(){held.fill(-1)}
}
