package app.mygs.receiver
import app.mygs.receiver.DecoderRecovery.Step.*
import org.junit.Assert.*
import org.junit.Test
class DecoderRecoveryTest {
 @Test fun eachFailureClimbsOneStepAndSoftwareIsSkippedWhenAlreadyInUse(){
  val r=DecoderRecovery()
  assertEquals(listOf(FLUSH,RESTART,RECREATE,SOFTWARE,GIVE_UP,GIVE_UP),List(6){r.failed(true)})
  assertEquals(GIVE_UP,r.worst)
  val s=DecoderRecovery()
  repeat(3){s.failed(false)}
  assertEquals(GIVE_UP,s.failed(false))
 }
 @Test fun enoughGoodOutputStartsTheLadderAgain(){
  val r=DecoderRecovery(healthyOutputs=3)
  r.failed(true);r.failed(true)
  repeat(2){r.output()}
  assertEquals(RECREATE,r.failed(true))
  repeat(3){r.output()}
  assertEquals(FLUSH,r.failed(true))
  assertEquals(RECREATE,r.worst)
 }
 private val ms=1_000_000L
 @Test fun steadyInputWithoutOutputForFiveSecondsIsAStall(){
  val r=DecoderRecovery()
  assertFalse(r.stalled(10_000*ms))
  for(t in 1000..5900 step 100)r.input(t*ms)
  assertFalse(r.stalled(5_950*ms))
  r.input(6_000*ms)
  assertTrue(r.stalled(6_000*ms))
  r.output()
  assertFalse(r.stalled(6_001*ms))
  r.input(6_100*ms);r.failed(true)
  assertFalse(r.stalled(20_000*ms))
 }
 @Test fun aFrameHeldOverAStillScreenIsNotAStall(){
  val r=DecoderRecovery()
  // The decoder keeps the last frame of a still screen until more input comes.
  r.input(1_000*ms)
  assertFalse(r.stalled(6_000*ms));assertFalse(r.stalled(60_000*ms))
  // Video comes back: the wait starts again from that input.
  r.input(61_000*ms)
  assertFalse(r.stalled(61_000*ms))
  for(t in 61_100..65_900 step 100)r.input(t*ms)
  assertFalse(r.stalled(65_900*ms))
  r.input(66_000*ms);assertTrue(r.stalled(66_000*ms))
 }
 @Test fun aSoftwareDecoderIsTriedOnlyForH264WithinTheSoftwareCap(){
  assertTrue(DecoderRecovery.softwarePlays("h264",1280,720,60))
  assertFalse(DecoderRecovery.softwarePlays("h264",1920,1080,60))
  assertFalse(DecoderRecovery.softwarePlays("h264",1280,720,120))
  assertFalse(DecoderRecovery.softwarePlays("hevc",1280,720,60))
 }
 @Test fun softwareDecodersFollowThePlatformPickUntilAskedFor(){
  assertEquals(listOf("c2.qti.avc","c2.android.avc"),DecoderRecovery.order("c2.qti.avc",listOf("c2.android.avc"),false))
  assertEquals(listOf("c2.android.avc","c2.qti.avc"),DecoderRecovery.order("c2.qti.avc",listOf("c2.android.avc"),true))
  assertEquals(listOf("c2.android.avc"),DecoderRecovery.order(null,listOf("c2.android.avc"),false))
  assertEquals(listOf("c2.android.avc"),DecoderRecovery.order("c2.android.avc",listOf("c2.android.avc"),false))
 }
 @Test fun theCrashCountPersistsStepsDownAndClearsAfterAHealthyStream(){
  val saved=HashMap<String,Int>()
  fun health()=DecoderHealth({saved["crashes"]?:0},{saved["crashes"]=it})
  assertFalse(health().plainConfig)
  health().crashed()
  assertTrue(health().plainConfig);assertFalse(health().safeMode)
  health().crashed()
  assertTrue(health().safeMode)
  repeat(20){health().crashed()}
  assertEquals(9,health().crashes)
  health().healthy()
  assertEquals(0,saved["crashes"])
 }
 /** A decoder that takes input but gives no output, run with the session's watchdog; returns the steps met and the stall, if any, by [endMs]. */
 private fun ladder(acceptsInputAfterFailure:Boolean,endMs:Long):Pair<List<DecoderRecovery.Step>,Pair<Long,Stall>?> {
  val r=DecoderRecovery();val w=VideoWatchdog();val steps=mutableListOf<DecoderRecovery.Step>();var keyframeAt=0L
  w.start(0,0);w.check(0,1)
  for(t in 16L..endMs step 16){
   val now=t*ms;w.packet(now)
   // After a failure the queue waits for the key frame the host sends about 100 ms later.
   if(t>=keyframeAt&&(steps.isEmpty()||acceptsInputAfterFailure))r.input(now)
   if(r.stalled(now)){steps+=r.failed(true);keyframeAt=t+100}
   // Playback stops holding at the give-up: it waits for the host's new codec.
   if(r.climbing(now)&&steps.lastOrNull()!=GIVE_UP)w.pause(now,1) else w.check(now,1)?.let{return steps to (t to it)}
  }
  return steps to null
 }
 @Test fun theStallWatchdogWaitsWhileTheLadderClimbs(){
  val (steps,stall)=ladder(true,60_000)
  assertEquals(listOf(FLUSH,RESTART,RECREATE,SOFTWARE,GIVE_UP),steps.take(5))
  assertNotNull("The watchdog still ends a stream the ladder could not save",stall)
 }
 @Test fun aDecoderThatStopsTakingInputStillEndsTheStream(){
  val (steps,stall)=ladder(false,60_000)
  assertEquals(listOf(FLUSH),steps)
  assertEquals(Stall.NO_KEYFRAME,stall!!.second);assertTrue(stall.first<25_000)
 }
}
