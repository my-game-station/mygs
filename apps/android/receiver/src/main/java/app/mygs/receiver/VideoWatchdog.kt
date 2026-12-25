package app.mygs.receiver

/** Why a live stream stopped showing a picture ([VideoWatchdog]); [words] is the reason in plain words, [reason] its end code. */
enum class Stall(val words:String,val reason:String) {
 NO_PACKETS("No video arrived for 10 seconds","no-video-packets"),
 NO_KEYFRAME("Video arrived but no picture could be decoded for 10 seconds","no-keyframe")
}

/**
 * Watches an attached stream while the control link is alive, the same rule as the Linux client's watchdog.
 * The host can stop sending on a still screen, so silence alone is not a stall: no video for [limitNs] ends the
 * stream only before the first picture or when audio stopped too (a stream without audio: only before the first picture),
 * and no newly decoded frame ([pictures]) for [limitNs]
 * only while video keeps arriving (gaps under [quietNs]).
 * Pure, the caller passes the clock, so it is tested with a fake one. Not thread safe: one worker owns it.
 */
class VideoWatchdog(private val limitNs:Long=10_000_000_000L,private val quietNs:Long=1_000_000_000L,private val firstPictureNs:Long=120_000_000_000L) {
 private var packetAt=0L
 private var audioAt=0L
 private var frameAt=0L
 private var frames=0L
 private var shown=false
 private var running=false
 /** The host said its capture waits for the game (`capture.status`): until a picture shows, no video ends
  * the stream only [firstPictureNs] after the status, the host's own wait (`FIRST_PICTURE_LIMIT`, host/src/runtime_capture_fallback.rs). A game still starting can send a few blank frames, then nothing. */
 private var held=false
 /** When the hold began: the first-picture wait counts from here, as the host's does from launch. */
 private var heldAt=0L
 /** The first packet after the hold was reported. */
 private var told=false
 /** The stream carries no audio (Stream audio Off), so its silence says nothing. */
 private var audioOff=false
 /** A stream attached (or attached again): every timer starts now. A hold stays: the status may come before the attach reply. */
 fun start(now:Long,rendered:Long,audioOff:Boolean=false){packetAt=now;audioAt=now;frameAt=now;frames=rendered;shown=false;running=true;this.audioOff=audioOff}
 /** A `capture.status` arrived; the host bounds the wait itself. */
 fun hold(now:Long){if(!held)heldAt=now;held=true;told=false}
 /** A new stream format: the video timer starts now. */
 fun release(now:Long){if(held){held=false;packetAt=now;frameAt=now}}
 /** A disconnect ends this capture's wait. A later status can still precede the next attach reply. */
 fun stop(){
  running=false
  held=false
  told=false
 }
 /** No picture can show (no surface): the picture timer waits. */
 fun pause(now:Long,rendered:Long){frameAt=now;frames=rendered}
 /** A video packet; after a still screen the picture timer starts again with it. True for the first one after a hold. */
 fun packet(now:Long):Boolean{val first=held&&!told;if(first||now-packetAt>=quietNs)frameAt=now;told=told||held;packetAt=now;return first}
 fun audio(now:Long){audioAt=now}
 /** The stall to end the stream for, or null. */
 fun check(now:Long,rendered:Long):Stall? {
  if(!running)return null
  if(rendered>frames){frames=rendered;frameAt=now;shown=true;held=false}
  val waited=if(held)now-heldAt>=firstPictureNs else now-packetAt>=limitNs
  return when {
   !(held&&!told)&&waited&&(!shown||!audioOff&&now-audioAt>=limitNs)->Stall.NO_PACKETS
   now-frameAt>=limitNs&&now-packetAt<quietNs->Stall.NO_KEYFRAME
   else->null
  }
 }
 companion object {
  /** The picture count to watch: frames the decoder put out. Android's frame-rendered notice is not that: a frame the
   * compositor never latches, or supersedes, gets none, so it can stop while the stream plays. */
  fun pictures(reading:ReceiverTelemetry)=reading.decodedFrames
 }
}
