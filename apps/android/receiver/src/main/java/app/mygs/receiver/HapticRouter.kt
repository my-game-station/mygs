package app.mygs.receiver

import org.json.JSONObject
import kotlin.math.*

/** The longest rumble lease played: the host's 500 ms lease, renewed every 250 ms, must outlast its renewal. */
const val MAX_LEASE_MS=500L
/** These patterns approximate effects on generic actuators, not native DualSense HD output. */
data class HapticPattern(val durations:LongArray,val amplitudes:IntArray) {
 init {require(durations.isNotEmpty()&&durations.size==amplitudes.size&&durations.size<=100);require(durations.all{it>0}&&durations.sum()<=MAX_LEASE_MS);require(amplitudes.all{it in 0..255})}
 fun gain(gain:Float)=HapticPattern(durations.copyOf(),amplitudes.map{(it*gain).roundToInt().coerceIn(0,255)}.toIntArray())
 fun remaining(elapsed:Long):HapticPattern? {var skip=elapsed.coerceAtLeast(0);val times=mutableListOf<Long>();val levels=mutableListOf<Int>();for(i in durations.indices){if(skip>=durations[i]){skip-=durations[i];continue};times.add(durations[i]-skip);levels.add(amplitudes[i]);skip=0};return if(times.isEmpty())null else HapticPattern(times.toLongArray(),levels.toIntArray())}
}
enum class HapticMode { OFF,CONTROLLER,PHONE,BOTH }
data class HapticSettings(val mode:HapticMode=HapticMode.CONTROLLER,val phoneGain:Float=1f,val controllerGain:Float=1f){init{require(phoneGain.isFinite()&&controllerGain.isFinite()&&phoneGain in 0f..2f&&controllerGain in 0f..2f)}}
interface HapticActuator {val available:Boolean;val amplitudeControl:Boolean;fun play(pattern:HapticPattern);fun cancel()
 /** Two motors driven apart (levels 0 to 255); false when this actuator has one, and the caller plays a pattern instead. */
 fun rumble(strong:Int,weak:Int,durationMs:Long):Boolean=false
 /** The impulse triggers (levels 0 to 255); false when this pad has none. Both 0 stops them alone. */
 fun triggerRumble(left:Int,right:Int,durationMs:Long):Boolean=false
 /** The light bar colour (0xRRGGBB); false when the pad has none. */
 fun light(rgb:Int):Boolean=false
 /** The player LEDs from the host's five-bit mask; false when the pad has none. */
 fun playerLeds(mask:Int):Boolean=false
 /** The pad is let go: its lights go back to Android's. */
 fun release(){}}
object HapticMixer {
 fun rumble(strength:Int,duration:Long):HapticPattern {require(strength in 0..65535);return HapticPattern(longArrayOf(duration.coerceIn(1,MAX_LEASE_MS)),intArrayOf((strength*255L/65535).toInt()))}
 /** Fixed-period PWM is an approximation for motors exposing only on/off. */
 fun pulses(pattern:HapticPattern):HapticPattern {
  val times=mutableListOf<Long>();val levels=mutableListOf<Int>()
  for(i in pattern.durations.indices){var left=pattern.durations[i];while(left>0){val period=minOf(10L,left);val level=pattern.amplitudes[i];val on=(period*level/255.0).roundToLong().coerceIn(0,period);val off=period-on;if(off>0){times.add(off);levels.add(0)};if(on>0){times.add(on);levels.add(255)};left-=period}}
  return HapticPattern(times.toLongArray(),levels.toIntArray())
 }
 /** 5ms RMS windows; validates the same bounded PCM domain as the wire protocol. */
 fun pcmEnvelope(sampleRate:Int,channels:Int,pcm:IntArray):HapticPattern {
  require(sampleRate in 8000..48000&&channels in 1..2&&pcm.isNotEmpty()&&pcm.size<=9600&&pcm.size%channels==0);require(pcm.all{it in -32768..32767})
  val frames=pcm.size/channels;val window=maxOf(1,sampleRate/200);val times=mutableListOf<Long>();val levels=mutableListOf<Int>();var start=0;var total=0L
  while(start<frames&&total<200){val end=minOf(frames,start+window);var square=0.0;for(i in start*channels until end*channels){val v=pcm[i]/32768.0;square+=v*v};val duration=minOf(200-total,((end-start)*1000.0/sampleRate).roundToLong().coerceAtLeast(1));times.add(duration);levels.add((sqrt(square/((end-start)*channels))*255).roundToInt().coerceIn(0,255));total+=duration;start=end}
  return HapticPattern(times.toLongArray(),levels.toIntArray())
 }
 fun smooth(pattern:HapticPattern):HapticPattern {val levels=pattern.amplitudes.mapIndexed{i,_->val from=maxOf(0,i-2);(from..i).map{pattern.amplitudes[it]}.average().roundToInt()}.toIntArray();return HapticPattern(pattern.durations.copyOf(),levels)}
}
/** Main-thread routing with a generation lease covering session and device changes. */
class HapticRouter(private val phone:HapticActuator,private val clock:()->Long) {
 private var controller:HapticActuator?=null;private var controllerKey:String?=null;private var session:String?=null
 @Volatile var generation=0L;private set
 var settings=HapticSettings();set(value){cancel();generation++;field=value}
 /** 0.45, 0.70 or 1.0 on top of the gains; 1.0 keeps the TV's amplitudes unchanged. */
 var strength=1f;set(value){require(value.isFinite()&&value in 0f..1f);field=value}
 /** The phone is the controller (an on-screen one plays): Controller and Both play as Phone. The TV never sets it. */
 var phoneIsController=false
 private val toController get()=!phoneIsController&&(settings.mode==HapticMode.CONTROLLER||settings.mode==HapticMode.BOTH)
 private val toPhone get()=if(phoneIsController)settings.mode!=HapticMode.OFF else settings.mode==HapticMode.PHONE||settings.mode==HapticMode.BOTH
 /** Short phone pulse for an on-screen press; silent in Off, and in Controller unless the phone is the controller; cancelled by the next game rumble. */
 fun tick(durationMs:Int){if(!toPhone)return;apply(phone,HapticMixer.rumble(65535,durationMs.toLong()).gain(settings.phoneGain*strength))}
 fun begin(sessionId:String){if(session!=sessionId){cancel();generation++;session=sessionId}}
 fun replaceController(key:String?,actuator:HapticActuator?){if(key!=controllerKey){cancel();controller?.release();generation++;controllerKey=key;controller=actuator}}
 /** The pad seated in [slot] (null when it left) takes that slot's rumble alone. */
 private val slotPads=HashMap<Int,HapticActuator>()
 fun slotController(slot:Int,actuator:HapticActuator?){slotPads.remove(slot)?.let{it.cancel();it.release()};actuator?.let{slotPads[slot]=it}}
 fun stop(){cancel();controller?.release();slotPads.values.forEach{it.release()};generation++;session=null;slotPads.clear()}
 fun cancel(){phone.cancel();controller?.cancel();slotPads.values.forEach{it.cancel()}}
 fun availability():String="Phone: ${if(phone.available)if(phone.amplitudeControl)"amplitude" else "pulsed" else "unavailable"}; controller: ${controller?.let{if(it.available)if(it.amplitudeControl)"amplitude" else "pulsed" else "unavailable"}?:"unavailable"}"
 private fun apply(target:HapticActuator?,pattern:HapticPattern?){if(target==null||!target.available)return;target.cancel();if(pattern!=null&&pattern.amplitudes.any{it>0})target.play(if(target.amplitudeControl)pattern else HapticMixer.pulses(pattern))}
 /** A controller with two motors gets the heavy and the light level each on its own motor. */
 private fun dual(strong:Int,weak:Int,left:Long,pad:HapticActuator?=controller):Boolean {
  val target=pad?.takeIf{it.available}?:return false
  fun level(v:Int)=(v*255L/65535*settings.controllerGain*strength).roundToInt().coerceIn(0,255)
  return left>0&&target.rumble(level(strong),level(weak),left)
 }
 private fun eligible(generation:Long)=session!=null&&generation==this.generation
 /** [slot] is the feedback's: slot 0 plays as before unless a separately seated pad holds it; another slot only on its own pad. */
 fun rumble(strong:Int,weak:Int,durationMs:Long,generation:Long,receivedAt:Long,slot:Int=0,mirrorToPhone:Boolean=false){
  require(strong in 0..65535&&weak in 0..65535&&durationMs in 0..1000);if(!eligible(generation))return
  val seated=slotPads[slot]
  if(seated!=null||slot!=0){
   if(seated==null)return
   val both=mirrorToPhone&&settings.mode==HapticMode.BOTH
   val onPhone=mirrorToPhone&&(both||settings.mode==HapticMode.PHONE)
   if(durationMs==0L||strong==0&&weak==0){seated.cancel();if(onPhone)phone.cancel();return}
   val elapsed=(clock()-receivedAt).coerceAtLeast(0)
   if(settings.mode==HapticMode.CONTROLLER||settings.mode==HapticMode.BOTH){
    val level=if(both)strong else maxOf(strong,weak)
    if(!dual(strong,weak,durationMs.coerceAtMost(MAX_LEASE_MS)-elapsed,seated))apply(seated,HapticMixer.rumble(level,durationMs).gain(settings.controllerGain*strength).remaining(elapsed))
   }
   if(onPhone){
    val level=if(both)maxOf(weak,(strong*.15f).roundToInt()) else maxOf(strong,weak)
    apply(phone,HapticMixer.rumble(level,durationMs).gain(settings.phoneGain*strength).remaining(elapsed))
   }
   return
  }
  if(durationMs==0L||strong==0&&weak==0){phone.cancel();controller?.cancel();return}
  val elapsed=(clock()-receivedAt).coerceAtLeast(0);val both=!phoneIsController&&settings.mode==HapticMode.BOTH
  val controllerLevel=if(both)strong else maxOf(strong,weak);val phoneLevel=if(both)maxOf(weak,(strong*.15f).roundToInt())else maxOf(strong,weak)
  val c=HapticMixer.rumble(controllerLevel,durationMs).gain(settings.controllerGain*strength).remaining(elapsed);val p=HapticMixer.rumble(phoneLevel,durationMs).gain(settings.phoneGain*strength).remaining(elapsed)
  if(toController&&!dual(strong,weak,durationMs.coerceAtMost(MAX_LEASE_MS)-elapsed))apply(controller,c)
  if(toPhone)apply(phone,p)
 }
 /** The pad that takes [slot]'s feedback: the seated one, or slot 0's own pad; null for any other slot. */
 private fun padFor(slot:Int)=slotPads[slot]?:if(slot==0)controller else null
 /** Impulse triggers on the pad that holds [slot], leased like rumble and played only when haptics go to the controller. */
 fun triggerRumble(left:Int,right:Int,durationMs:Long,generation:Long,receivedAt:Long,slot:Int=0){
  require(left in 0..65535&&right in 0..65535&&durationMs in 0..1000);if(!eligible(generation))return
  val pad=padFor(slot)?:return
  if(settings.mode!=HapticMode.CONTROLLER&&settings.mode!=HapticMode.BOTH)return
  if(phoneIsController&&slot !in slotPads)return
  if(durationMs==0L||left==0&&right==0){pad.triggerRumble(0,0,0);return}
  val left_=durationMs.coerceAtMost(MAX_LEASE_MS)-(clock()-receivedAt).coerceAtLeast(0);if(left_<=0)return
  fun level(v:Int)=(v*255L/65535*settings.controllerGain*strength).roundToInt().coerceIn(0,255)
  pad.takeIf{it.available}?.triggerRumble(level(left),level(right),left_)
 }
 /** Light bar colour from the host; lights follow the pad, not the haptic mode. */
 fun light(rgb:Int,generation:Long,slot:Int=0){if(eligible(generation))padFor(slot)?.light(rgb)}
 fun playerLeds(mask:Int,generation:Long,slot:Int=0){if(eligible(generation))padFor(slot)?.playerLeds(mask)}
 /** The host's trigger rumble, light and player LED feedback; other kinds are not for this method. */
 fun feedback(f:JSONObject,generation:Long,receivedAt:Long){
  val slot=f.optInt("slot",0)
  when(f.optString("kind")){
   "trigger_rumble"->triggerRumble(f.getInt("left"),f.getInt("right"),f.getLong("duration_ms"),generation,receivedAt,slot)
   "light"->f.getJSONArray("rgb").let{light((it.getInt(0) and 255 shl 16) or (it.getInt(1) and 255 shl 8) or (it.getInt(2) and 255),generation,slot)}
   "player_leds"->playerLeds(f.getInt("mask"),generation,slot)
  }
 }
 fun hdHaptics(sampleRate:Int,channels:Int,pcm:IntArray,generation:Long,receivedAt:Long){if(!eligible(generation))return;val pattern=HapticMixer.pcmEnvelope(sampleRate,channels,pcm);val elapsed=(clock()-receivedAt).coerceAtLeast(0);if(toPhone)apply(phone,pattern.gain(settings.phoneGain*strength).remaining(elapsed));if(toController)apply(controller,HapticMixer.smooth(pattern).gain(settings.controllerGain*strength).remaining(elapsed))}
 fun test(){cancel();generation++;val pattern=HapticMixer.rumble(32000,120);if(toPhone)apply(phone,pattern.gain(settings.phoneGain*strength));if(toController)apply(controller,pattern.gain(settings.controllerGain*strength))}
}
