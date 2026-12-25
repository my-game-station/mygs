package app.mygs.core.stream

import org.json.JSONArray
import org.json.JSONObject

/** The host's Resolution value that follows every size the game renders: a game's own value only, never Settings. */
const val FOLLOW_GAME="auto"
/** The answer No to [ResolutionStatus.ask]: nothing changes, the host keeps the answer. */
const val KEEP_SIZE="keep"
const val RESOLUTION_KEY="display.resolution"

/**
 * The host's `resolution.status` (resolution-follow-v1): whose value decides the
 * size ([mode] `auto`, `fixed` or `settings`), the size the game renders ([game], null where the host cannot see it), the
 * size streamed now and whether to ask the question once.
 */
data class ResolutionStatus(val mode:String,val game:Pair<Int,Int>?,val stream:Pair<Int,Int>,val ask:Boolean){
 /** The line under the overlay's Resolution row. */
 val note get()=game?.let{"Game ${size(it)} · stream ${size(stream)}"}?:"Stream ${size(stream)}"
 /** The question for [title]: the game renders more than the stream. */
 fun question(title:String)=game?.let{"$title renders ${size(it)}. Stream it at that size?"}
 companion object {
  /** The app's `resolution_status` event; null when it is not one this receiver reads. */
  fun from(event:JSONObject):ResolutionStatus?{
   val stream=pair(event.optJSONArray("stream"))?:return null
   return ResolutionStatus(event.optString("mode"),pair(event.optJSONArray("game")),stream,event.optBoolean("ask"))
  }
  private fun pair(a:JSONArray?)=a?.takeIf{it.length()==2}?.let{it.optInt(0) to it.optInt(1)}?.takeIf{(w,h)->w>0&&h>0}
  fun size(s:Pair<Int,Int>)="${s.first} × ${s.second}"
 }
}
