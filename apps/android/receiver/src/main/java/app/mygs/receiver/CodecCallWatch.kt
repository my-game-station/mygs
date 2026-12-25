package app.mygs.receiver

/**
 * Watches the receiver worker's calls into the playback, where every `MediaCodec` call is made (dequeue, queue,
 * flush, reset, configure, release). The worker marks [enter] and [exit]; another thread asks [hung]. A call open for
 * [limitNs] never returned: the decoder hangs, and only ending the stream frees the picture. Calls do not nest; a call that chains codec steps marks each one, so only one blocked step counts.
 * Pure, the caller passes the clock.
 */
class CodecCallWatch(private val limitNs:Long=LIMIT_S*1_000_000_000L) {
 @Volatile private var since=IDLE
 fun enter(nowNs:Long){since=nowNs}
 fun exit(){since=IDLE}
 /** The open call moved on to its next codec step: the limit counts from [nowNs]. No effect between calls. */
 fun mark(nowNs:Long){if(since!=IDLE)since=nowNs}
 /** A call is in progress now. */
 val open get()=since!=IDLE
 fun hung(nowNs:Long)=since.let{it!=IDLE&&nowNs-it>=limitNs}
 companion object {
  private const val IDLE=Long.MIN_VALUE
  const val CHECK_MS=250L
  /** The default limit, in seconds; the words that end the stream name it. */
  const val LIMIT_S=2L
 }
}
