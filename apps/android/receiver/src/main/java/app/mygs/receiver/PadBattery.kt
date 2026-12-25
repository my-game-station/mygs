package app.mygs.receiver
import android.hardware.BatteryState
import android.os.Build
import android.view.InputDevice
import org.json.JSONObject
import kotlin.math.roundToInt

/**
 * Each pad's battery for `ControllerState.battery` (sent only to a host listing `input-v2`), read
 * at most once per [everyMs] per pad: [read] (BatteryState) is a binder call, the input tick is 50 Hz.
 */
class PadBatteries(private val everyMs:Long=30_000,private val read:(Int)->JSONObject?=::readPadBattery) {
 private val cache=HashMap<Int,Pair<Long,JSONObject?>>()
 @Synchronized fun of(id:Int,now:Long):JSONObject? {
  cache[id]?.let{(at,v)->if(now-at<everyMs)return v}
  return read(id).also{cache[id]=now to it}
 }
 @Synchronized fun clear(){cache.clear()}
}
/** `{percent, charging}` of device [id], null before Android 12 or when it reports no battery. */
fun readPadBattery(id:Int):JSONObject? {
 if(Build.VERSION.SDK_INT<31)return null
 val b=InputDevice.getDevice(id)?.batteryState?.takeIf{it.isPresent}?:return null
 val level=b.capacity.takeIf{it.isFinite()}?:return null
 return JSONObject().put("percent",(level*100).roundToInt().coerceIn(0,100)).put("charging",b.status==BatteryState.STATUS_CHARGING)
}
