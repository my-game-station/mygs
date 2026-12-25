package app.mygs.receiver
import android.os.Build
import android.os.CombinedVibration
import android.os.Vibrator
import android.os.VibratorManager
import android.os.VibrationEffect
import android.view.InputDevice
/** Android adapter; pure routing/mixing stays independently JVM-testable. */
class AndroidHaptics(private val motor:Vibrator?):HapticActuator {
 override val available:Boolean get()=motor?.hasVibrator()==true
 override val amplitudeControl:Boolean get()=motor?.hasAmplitudeControl()==true
 override fun play(pattern:HapticPattern){if(!available)return;try{if(amplitudeControl){motor!!.vibrate(VibrationEffect.createWaveform(pattern.durations,pattern.amplitudes,-1))}else{
  // Legacy waveform timings alternate off/on. Preserve bounded PWM timings by
  // inserting zero-duration alternations when neighboring segments share state.
  val timings=mutableListOf<Long>();var expectsOn=false
  for(i in pattern.durations.indices){val on=pattern.amplitudes[i]>0;if(on!=expectsOn){timings.add(0);expectsOn=!expectsOn};timings.add(pattern.durations[i]);expectsOn=!expectsOn}
  motor!!.vibrate(VibrationEffect.createWaveform(timings.toLongArray(),-1))
 }}catch(_:SecurityException){cancel()}catch(_:IllegalArgumentException){cancel()}}
 override fun cancel(){try{motor?.cancel()}catch(_:SecurityException){}}
}
/**
 * A controller's own motors. Android 12 and later expose both motors of a rumble pad, each with
 * its own level; older versions expose one vibrator at most. A controller with none (many pads
 * over Bluetooth on older TVs) gets an actuator that is never available.
 */
fun padHaptics(device:InputDevice):HapticActuator=runCatching{
 if(Build.VERSION.SDK_INT>=31){
  val manager=device.vibratorManager;val ids=manager.vibratorIds
  val lights=runCatching{padLightsOf(device)}.getOrNull()
  val triggers=if(ids.size>=TRIGGER_VIBRATORS)ids[2] to ids[3] else null
  if(ids.size>=2&&ids.take(2).all{manager.getVibrator(it).hasAmplitudeControl()})return@runCatching DualMotors(manager,ids[0],ids[1],triggers,lights)
  if(lights!=null)return@runCatching DualMotors(manager,-1,-1,null,lights)
 }
 @Suppress("DEPRECATION") AndroidHaptics(device.vibrator)
}.getOrElse{AndroidHaptics(null)}
/** A pad's own lights (Android 12 and later): the colour light bar and the player number light, either may be missing. */
@android.annotation.TargetApi(31) class PadLights(private val manager:android.hardware.lights.LightsManager,val rgb:android.hardware.lights.Light?,val player:android.hardware.lights.Light?) {
 private var session:android.hardware.lights.LightsManager.LightsSession?=null
 private fun apply(light:android.hardware.lights.Light,state:android.hardware.lights.LightState):Boolean {
  return try{val open=session?:manager.openSession().also{session=it};open.requestLights(android.hardware.lights.LightsRequest.Builder().addLight(light,state).build());true}catch(_:SecurityException){false}catch(_:IllegalStateException){session=null;false}
 }
 fun color(rgb:Int)=this.rgb?.let{apply(it,android.hardware.lights.LightState.Builder().setColor(0xFF000000.toInt() or rgb).build())}==true
 fun playerNumber(n:Int)=player?.let{apply(it,android.hardware.lights.LightState.Builder().setPlayerId(n).build())}==true
 fun close(){try{session?.close()}catch(_:Exception){};session=null}
}
/** Null when the pad has no colour light and no player light, or Android is older than 12. */
fun padLightsOf(device:InputDevice):PadLights?{
 if(Build.VERSION.SDK_INT<31)return null
 val manager=device.lightsManager;val all=manager.lights
 val rgb=all.firstOrNull{it.hasRgbControl()};val player=all.firstOrNull{it.type==android.hardware.lights.Light.LIGHT_TYPE_PLAYER_ID}
 return if(rgb==null&&player==null)null else PadLights(manager,rgb,player)
}
/** The host's five-bit player LED mask as a player number: the lit LEDs counted (0 is all off). */
fun playerNumberOf(mask:Int)=Integer.bitCount(mask and 0x1f)
/** The heavy motor is the first vibrator and the light one the second, as the controller test page plays them. */
@android.annotation.TargetApi(31) private class DualMotors(private val manager:VibratorManager,private val heavy:Int,private val light:Int,private val triggers:Pair<Int,Int>?=null,private val lights:PadLights?=null):HapticActuator {
 override val available=heavy>=0
 override val amplitudeControl=true
 override fun triggerRumble(left:Int,right:Int,durationMs:Long):Boolean {
  val (l,r)=triggers?:return false
  if(left==0&&right==0){try{manager.getVibrator(l).cancel();manager.getVibrator(r).cancel()}catch(_:SecurityException){};return true}
  val both=CombinedVibration.startParallel()
  if(left>0)both.addVibrator(l,VibrationEffect.createOneShot(durationMs,left))
  if(right>0)both.addVibrator(r,VibrationEffect.createOneShot(durationMs,right))
  run{both.combine()};return true
 }
 override fun light(rgb:Int)=lights?.color(rgb)==true
 override fun playerLeds(mask:Int)=lights?.playerNumber(playerNumberOf(mask))==true
 override fun release(){lights?.close()}
 override fun play(pattern:HapticPattern){run{CombinedVibration.createParallel(VibrationEffect.createWaveform(pattern.durations,pattern.amplitudes,-1))}}
 override fun rumble(strong:Int,weak:Int,durationMs:Long):Boolean {
  if(strong==0&&weak==0){cancel();return true}
  // A one-shot cannot have level 0: a motor left out of the combination is off.
  val both=CombinedVibration.startParallel()
  if(strong>0)both.addVibrator(heavy,VibrationEffect.createOneShot(durationMs,strong))
  if(weak>0)both.addVibrator(light,VibrationEffect.createOneShot(durationMs,weak))
  run{both.combine()};return true
 }
 private fun run(effect:()->CombinedVibration){try{manager.vibrate(effect())}catch(_:SecurityException){cancel()}catch(_:IllegalArgumentException){cancel()}catch(_:IllegalStateException){cancel()}}
 override fun cancel(){try{manager.cancel()}catch(_:SecurityException){}}
}
