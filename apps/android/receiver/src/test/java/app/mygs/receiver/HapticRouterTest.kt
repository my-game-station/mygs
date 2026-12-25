package app.mygs.receiver
import org.junit.Assert.*
import org.junit.Test
import org.json.JSONObject
import kotlin.math.roundToInt
class HapticRouterTest {
 class Motor(override val amplitudeControl:Boolean=true,override val available:Boolean=true):HapticActuator{val effects=mutableListOf<HapticPattern>();var cancels=0;override fun play(pattern:HapticPattern){effects.add(pattern)};override fun cancel(){cancels++}}
 @Test fun bothRoutesStrongToControllerAndDetailToPhone(){val phone=Motor();val pad=Motor();var now=100L;val router=HapticRouter(phone){now};router.replaceController("pad",pad);router.begin("session");router.settings=HapticSettings(HapticMode.BOTH,1f,1f);val generation=router.generation;router.rumble(65535,16000,100,generation,now);assertEquals(1,pad.effects.size);assertEquals(1,phone.effects.size);assertTrue(pad.effects.last().amplitudes.max()>phone.effects.last().amplitudes.max());assertEquals(100L,pad.effects.last().durations.sum());}
 @Test fun delayedAndStaleCallbacksCannotRestartEffects(){val phone=Motor();val router=HapticRouter(phone){500L};router.settings=HapticSettings(HapticMode.PHONE);router.begin("old");val old=router.generation;router.stop();router.begin("new");router.rumble(65535,65535,200,old,500);assertTrue(phone.effects.isEmpty());router.rumble(65535,65535,100,router.generation,100);assertTrue(phone.effects.isEmpty());router.rumble(65535,65535,200,router.generation,400);assertEquals(100L,phone.effects.single().durations.sum());}
 @Test fun replacingControllerCancelsAndInvalidatesOldCallback(){val phone=Motor();val old=Motor();val next=Motor();val router=HapticRouter(phone){0};router.replaceController("old",old);router.begin("session");val generation=router.generation;router.replaceController("new",next);router.rumble(65535,0,100,generation,0);assertTrue(next.effects.isEmpty());assertTrue(old.cancels>0);assertTrue(phone.cancels>0);}
 @Test fun noAmplitudeMotorUsesBoundedPulses(){val phone=Motor(false);val router=HapticRouter(phone){0};router.settings=HapticSettings(HapticMode.PHONE);router.begin("session");router.rumble(20000,0,1000,router.generation,0);val pulse=phone.effects.single();assertTrue(pulse.durations.size>1);assertTrue(pulse.durations.sum()<=MAX_LEASE_MS);assertTrue(pulse.amplitudes.all{it==0||it==255});assertTrue(pulse.amplitudes.any{it==0});assertTrue(pulse.amplitudes.any{it==255});}
 @Test fun unavailableControllerDoesNotSilentlyChangeRouting(){val phone=Motor();val router=HapticRouter(phone){0};router.begin("session");router.rumble(65535,0,100,router.generation,0);assertTrue(phone.effects.isEmpty());router.settings=HapticSettings(HapticMode.PHONE);router.rumble(65535,0,100,router.generation,0);assertFalse(phone.effects.isEmpty());}
 @Test fun pcmEnvelopeIsBoundedAndPreservesQuietAndLoudSections(){val pcm=IntArray(480){if(it<240)0 else 20000};val envelope=HapticMixer.pcmEnvelope(24000,1,pcm);assertEquals(20L,envelope.durations.sum());assertEquals(0,envelope.amplitudes.first());assertTrue(envelope.amplitudes.last()>0);try{HapticMixer.pcmEnvelope(1,1,pcm);fail()}catch(_:IllegalArgumentException){};try{HapticMixer.pcmEnvelope(48000,2,intArrayOf(40000,0));fail()}catch(_:IllegalArgumentException){}}
 @Test fun aTwoMotorControllerGetsEachLevelOnItsOwnMotor(){
  val calls=mutableListOf<Triple<Int,Int,Long>>();val pad=object:HapticActuator{override val available=true;override val amplitudeControl=true;override fun play(pattern:HapticPattern){fail()};override fun cancel(){};override fun rumble(strong:Int,weak:Int,durationMs:Long):Boolean{calls.add(Triple(strong,weak,durationMs));return true}}
  var now=100L;val router=HapticRouter(Motor()){now};router.replaceController("pad",pad);router.begin("session")
  router.rumble(65535,0,1000,router.generation,now);now=150;router.rumble(0,32768,100,router.generation,100)
  assertEquals(listOf(Triple(255,0,500L),Triple(0,127,50L)),calls)
  // Too late to play: nothing reaches the motors.
  now=400;router.rumble(65535,65535,100,router.generation,100);assertEquals(2,calls.size)
 }
 @Test fun stopAndZeroRumbleCancelBothMotors(){val phone=Motor();val pad=Motor();val router=HapticRouter(phone){0};router.replaceController("pad",pad);router.begin("session");router.rumble(0,0,100,router.generation,0);assertTrue(phone.effects.isEmpty());assertTrue(pad.effects.isEmpty());assertTrue(phone.cancels>0);assertTrue(pad.cancels>0);}
 @Test fun off_plays_nothing(){val phone=Motor();val pad=Motor();val router=HapticRouter(phone){0};router.replaceController("pad",pad);router.begin("s");router.settings=HapticSettings(HapticMode.OFF);router.begin("s2");router.rumble(65535,65535,100,router.generation,0);router.tick(20);router.test();assertTrue(phone.effects.isEmpty());assertTrue(pad.effects.isEmpty())}
 @Test fun strength_scales_amplitude(){val phone=Motor();val router=HapticRouter(phone){0};router.settings=HapticSettings(HapticMode.PHONE);router.strength=0.45f;router.begin("s");router.rumble(65535,65535,100,router.generation,0);assertEquals((255*0.45f).roundToInt(),phone.effects.single().amplitudes.single())}
 @Test fun tick_is_silent_with_controller_only(){val phone=Motor();val router=HapticRouter(phone){0};router.tick(20);assertTrue(phone.effects.isEmpty());router.settings=HapticSettings(HapticMode.PHONE);router.tick(20);assertEquals(1,phone.effects.size)}
 class Live:HapticActuator{override val available=true;override val amplitudeControl=true;var playing:HapticPattern?=null;override fun play(pattern:HapticPattern){playing=pattern};override fun cancel(){playing=null}}
 @Test fun rumble_replaces_a_running_tick(){val phone=Live();val router=HapticRouter(phone){0};router.settings=HapticSettings(HapticMode.PHONE);router.begin("s");router.tick(20);val tick=phone.playing;assertNotNull(tick);router.rumble(65535,0,100,router.generation,0);assertNotSame(tick,phone.playing);assertEquals(100L,phone.playing!!.durations.sum())}
 @Test fun switching_to_off_stops_a_running_effect(){val phone=Live();val pad=Live();val router=HapticRouter(phone){0};router.replaceController("pad",pad);router.begin("s");router.settings=HapticSettings(HapticMode.BOTH);router.rumble(65535,65535,100,router.generation,0);assertNotNull(phone.playing);assertNotNull(pad.playing);router.settings=HapticSettings(HapticMode.OFF);assertNull(phone.playing);assertNull(pad.playing)}
 @Test fun with_the_phone_as_controller_every_mode_but_off_plays_on_the_phone_at_the_phone_level(){
  for(mode in HapticMode.values()){
   val phone=Motor();val pad=Motor();val router=HapticRouter(phone){0};router.replaceController("pad",pad);router.phoneIsController=true
   router.settings=HapticSettings(mode);router.begin("s");router.rumble(65535,16000,100,router.generation,0)
   if(mode==HapticMode.OFF)assertTrue(phone.effects.isEmpty()) else assertEquals(listOf(255),phone.effects.single().amplitudes.toList())
   assertTrue(mode.name,pad.effects.isEmpty())
   router.tick(12);assertEquals(mode.name,if(mode==HapticMode.OFF)0 else 2,phone.effects.size)
  }
 }
 @Test fun a_seated_pad_takes_only_its_slots_rumble(){
  val phone=Motor();val first=Motor();val second=Motor();val router=HapticRouter(phone){0};router.replaceController("pad",first);router.begin("s")
  router.slotController(1,second)
  router.rumble(65535,0,100,router.generation,0,slot=1)
  assertEquals(1,second.effects.size);assertTrue(first.effects.isEmpty());assertTrue(phone.effects.isEmpty())
  router.rumble(65535,0,100,router.generation,0,slot=2)
  assertEquals(1,second.effects.size)
  router.rumble(65535,0,100,router.generation,0)
  assertEquals(1,first.effects.size);assertEquals(1,second.effects.size)
  router.slotController(1,null);assertTrue(second.cancels>0)
 }
 @Test fun phone_vibration_can_follow_one_seated_pad(){
  val phone=Motor();val first=Motor();val second=Motor();val router=HapticRouter(phone){0}
  router.begin("s");router.settings=HapticSettings(HapticMode.PHONE)
  router.slotController(1,first);router.slotController(2,second)
  router.rumble(65535,0,100,router.generation,0,slot=2)
  assertTrue(phone.effects.isEmpty())
  router.rumble(65535,0,100,router.generation,0,slot=1,mirrorToPhone=true)
  assertEquals(1,phone.effects.size)
  assertTrue(first.effects.isEmpty()&&second.effects.isEmpty())
 }
 class Pad:HapticActuator{val triggers=mutableListOf<Triple<Int,Int,Long>>();val colors=mutableListOf<Int>();val leds=mutableListOf<Int>();var released=0
  override val available=true;override val amplitudeControl=true;override fun play(pattern:HapticPattern){};override fun cancel(){}
  override fun triggerRumble(left:Int,right:Int,durationMs:Long):Boolean{triggers.add(Triple(left,right,durationMs));return true}
  override fun light(rgb:Int):Boolean{colors.add(rgb);return true};override fun playerLeds(mask:Int):Boolean{leds.add(mask);return true};override fun release(){released++}}
 @Test fun triggerRumbleLightAndPlayerLedsReachTheSeatedPad(){
  val pad=Pad();val second=Pad();var now=100L;val router=HapticRouter(Motor()){now};router.replaceController("pad",pad);router.slotController(1,second);router.begin("s")
  router.feedback(JSONObject("""{"kind":"trigger_rumble","left":65535,"right":0,"duration_ms":1000,"slot":0}"""),router.generation,now)
  router.feedback(JSONObject("""{"kind":"light","rgb":[255,128,1],"slot":1}"""),router.generation,now)
  router.feedback(JSONObject("""{"kind":"player_leds","mask":10}"""),router.generation,now)
  assertEquals(listOf(Triple(255,0,500L)),pad.triggers);assertEquals(listOf(0xFF8001),second.colors);assertEquals(listOf(10),pad.leds);assertTrue(pad.colors.isEmpty()&&second.triggers.isEmpty())
  router.feedback(JSONObject("""{"kind":"trigger_rumble","left":0,"right":0,"duration_ms":0}"""),router.generation,now);assertEquals(Triple(0,0,0L),pad.triggers.last())
 }
 @Test fun triggerRumbleIsGatedLikeRumbleButLightsAreNot(){
  val pad=Pad();val router=HapticRouter(Motor()){0};router.replaceController("pad",pad);router.begin("s");router.settings=HapticSettings(HapticMode.OFF);router.begin("s2")
  router.triggerRumble(65535,65535,100,router.generation,0);router.light(0xFF0000,router.generation);router.triggerRumble(1,1,100,router.generation-1,0,)
  assertTrue(pad.triggers.isEmpty());assertEquals(1,pad.colors.size)
  router.settings=HapticSettings(HapticMode.CONTROLLER);router.triggerRumble(65535,0,100,router.generation,0,3);assertTrue(pad.triggers.isEmpty())
  router.stop();assertEquals(1,pad.released)
 }
 @Test fun aPadWithoutTheHardwareIgnoresTheseSilently(){val phone=Motor();val router=HapticRouter(phone){0};router.replaceController("pad",Motor());router.begin("s");router.triggerRumble(65535,65535,100,router.generation,0);router.light(1,router.generation);router.playerLeds(1,router.generation);assertTrue(phone.effects.isEmpty())}
 // The host renews a steady rumble every 250 ms with a 500 ms lease: each lease must outlast the renewal.
 @Test fun aSteadyRumbleLeaseOutlastsTheHostsRenewal(){
  val calls=mutableListOf<Long>();val pad=object:HapticActuator{override val available=true;override val amplitudeControl=true;override fun play(pattern:HapticPattern){fail()};override fun cancel(){};override fun rumble(strong:Int,weak:Int,durationMs:Long):Boolean{calls.add(durationMs);return true}}
  val phone=Motor();val pulsed=Motor(false);val router=HapticRouter(phone){0};router.replaceController("pad",pad);router.begin("s");router.settings=HapticSettings(HapticMode.BOTH)
  router.rumble(65535,65535,500,router.generation,0);assertTrue(calls.single()>250);assertTrue(phone.effects.single().durations.sum()>250)
  val other=HapticRouter(pulsed){0};other.settings=HapticSettings(HapticMode.PHONE);other.begin("s");other.rumble(20000,0,500,other.generation,0);assertTrue(pulsed.effects.single().durations.sum()>250)
 }
}
