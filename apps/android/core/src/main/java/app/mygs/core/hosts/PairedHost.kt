package app.mygs.core.hosts

/**
 * A member of the group that runs games, as the library and play reach it (`GroupStatus.hosts`).
 * `id` is the SHA-256 of its certificate. [address] is where it answered last; [reach] and
 * [names] are its other hints, [wake] its network cards.
 */
data class PairedHost(val id:String,val name:String,val address:String,val certificate:ByteArray,val wake:List<WakeInterface>?=null,val quiet:Boolean?=null,val reach:List<String> =emptyList(),val names:List<String> =emptyList()){
 override fun equals(other:Any?)=other is PairedHost&&other.id==id&&other.name==name&&other.address==address&&other.wake==wake&&other.quiet==quiet&&other.reach==reach&&other.names==names
 override fun hashCode()=id.hashCode()
 override fun toString()="PairedHost($name)"
}

/** A device is online while this device reached it within this (as on the desktop). */
const val SEEN_WINDOW_MS=90_000L
/** A time just after [now] counts: an answer can land between two ticks of a screen's clock. */
fun seenRecently(lastSeen:Long?,now:Long)=lastSeen!=null&&lastSeen>0&&now-lastSeen<=SEEN_WINDOW_MS
