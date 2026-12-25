package app.mygs.receiver

/** Overflow-safe sample-time arithmetic, independent of attachment lifetime. */
object MediaTimes {
 fun framesToNs(frames:Long):Long {require(frames>=0);return Math.addExact(Math.multiplyExact(frames/48000L,1_000_000_000L),(frames%48000L)*1_000_000_000L/48000L)}
 fun signedFramesToNs(frames:Long):Long=if(frames>=0)framesToNs(frames)else Math.negateExact(framesToNs(Math.negateExact(frames)))
}
/** Maps one attachment's capture running-time to the receiver monotonic clock. */
class SharedMediaClock(private val playoutNs:Long=20_000_000L) {
 data class AudioPosition(val sourceOriginNs:Long,val frames:Long,val localNs:Long) {
  fun target(sourcePtsNs:Long):Long {val delta=Math.subtractExact(Math.subtractExact(sourcePtsNs,sourceOriginNs),MediaTimes.framesToNs(frames));return Math.addExact(localNs,delta)}
 }
 private var offset:Long?=null
 init {require(playoutNs in 0..100_000_000L)}
 fun reset(){offset=null}
 fun audioWriteTarget(sourcePtsNs:Long,nowNs:Long)=target(sourcePtsNs,nowNs,null)
 fun startAt(sourceOriginNs:Long,nowNs:Long){require(sourceOriginNs>=0);offset=Math.subtractExact(Math.addExact(nowNs,playoutNs),sourceOriginNs)}
 fun target(sourcePtsNs:Long,nowNs:Long,audio:AudioPosition?=null):Long {
  require(sourcePtsNs>=0){"Invalid source timestamp"}
  if(offset==null)startAt(sourcePtsNs,nowNs)
  // The ingress anchor bounds remote timestamps. Local audio presentation can
  // legitimately lag behind it (for example during Bluetooth output startup).
  // Applying the source bound to that projection rejects valid source frames.
  val ingressTarget=Math.addExact(offset!!,sourcePtsNs)
  require(Math.subtractExact(ingressTarget,nowNs)<=250_000_000L){"Source timestamp exceeds receiver scheduling horizon"}
  return audio?.target(sourcePtsNs)?:ingressTarget
 }
 fun tooLate(target:Long,nowNs:Long)=Math.subtractExact(nowNs,target)>100_000_000L
}
/** Frozen playback heads retain their observation time instead of chasing now. */
class PlaybackHeadClock {
 private var frames:Long?=null;private var localNs=0L
 fun reset(){frames=null;localNs=0}
 fun position(originNs:Long,head:Long,written:Long,nowNs:Long):SharedMediaClock.AudioPosition?{
  if(head !in 1..written)return null
  if(frames!=head){frames=head;localNs=nowNs}
  return SharedMediaClock.AudioPosition(originNs,head,localNs)
 }
}
/** Android's unsigned32-bit playback head wraps; extend it across long sessions. */
class PlaybackHeadCounter {
 private var previous:Long?=null;private var base=0L
 fun reset(){previous=null;base=0}
 fun sample(raw:Int):Long {
  val value=raw.toLong()and 0xffffffffL;val old=previous
  if(old!=null&&value<old){require(old-value>0x80000000L){"Audio playback head regressed"};base=Math.addExact(base,0x100000000L)}
  previous=value;return Math.addExact(base,value)
 }
 fun timestamp(value:Long,reference:Long):Long? {
  if(value<0)return null
  if(value>=0x100000000L)return value
  var extended=reference/0x100000000L*0x100000000L+value
  if(extended-reference>0x80000000L)extended-=0x100000000L
  else if(reference-extended>0x80000000L)extended+=0x100000000L
  return extended.takeIf{it>=0}
 }
}

/** First tracks rendezvous by available source PTS; legitimate boot has no deadline. */
class MediaRendezvous {
 private var video:Long?=null;private var audio:Long?=null
 fun reset(){video=null;audio=null}
 fun video(pts:Long){require(pts>=0);if(video==null)video=pts}
 fun audioAvailable(pts:Long?){require(pts==null||pts>=0);audio=pts}
 fun origin():Long? {val v=video?:return null;val a=audio?:return null;return maxOf(v,a)}
}
