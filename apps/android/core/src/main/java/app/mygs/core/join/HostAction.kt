package app.mygs.core.join

import android.os.Handler
import android.os.Looper
import app.mygs.core.hosts.PairedHost
import app.mygs.receiver.MygsReceiverSession
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

/**
 * One action on a paired host outside a stream (the game page's Swap players):
 * opens the control connection, sends [action] and hands the host's reply to [done] on the main
 * thread, then closes. Null when the host could not be reached or did not answer in [timeoutMs].
 */
fun hostAction(host:PairedHost,action:JSONObject,timeoutMs:Long=15_000,done:(JSONObject?)->Unit){
 val type=action.getString("type")
 val main=Handler(Looper.getMainLooper())
 val over=AtomicBoolean()
 var session:MygsReceiverSession?=null
 fun finish(reply:JSONObject?){if(over.compareAndSet(false,true)){runCatching{session?.close()};main.post{done(reply)}}}
 val listener=object:MygsReceiverSession.Listener{
  override fun onControl(generation:Long,json:String){
   val reply=runCatching{JSONObject(json)}.getOrNull()?:return
   when(reply.optString("mygs_action")){type->finish(reply);"connection_error","session_ended"->finish(null)}
  }
  override fun onFeedback(generation:Long,json:String){}
  override fun onError(generation:Long,message:String)=finish(null)
 }
 session=runCatching{MygsReceiverSession(host.address,host.certificate,listener)}.getOrElse{return finish(null)}
 if(over.get())runCatching{session.close()}
 else if(!session.command(action.toString()))finish(null)
 main.postDelayed({finish(null)},timeoutMs)
}

/** Swap players [a] and [b] (from 1) of the game [roster] shows, as of that roster; [done] gets null or why not. */
fun swapPlayers(host:PairedHost,roster:Roster,a:Int,b:Int,done:(String?)->Unit){
 val instance=roster.instance?:return done("The game is no longer running")
 hostAction(host,JSONObject().put("type","swap_controllers").put("session_id",instance)
  .put("players",org.json.JSONArray().put(a).put(b)).put("roster",roster.revision?:0)){r->done(failure(host,r,"The players could not be moved"))}
}

internal fun failure(host:PairedHost,reply:JSONObject?,fallback:String):String?=when{
 reply==null->"${host.name} did not answer"
 reply.optBoolean("ok")->null
 else->reply.optString("message").takeIf{it.isNotBlank()}?.let(::stripped)?:fallback
}
private fun stripped(text:String)=text.substringBefore(". Reconnect").trim().removeSuffix(".").replaceFirstChar{it.uppercase()}
