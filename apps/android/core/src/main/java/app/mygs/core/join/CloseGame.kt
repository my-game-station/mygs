package app.mygs.core.join

import android.os.Handler
import android.os.Looper
import app.mygs.core.hosts.PairedHost
import app.mygs.receiver.MygsReceiverSession
import app.mygs.receiver.CloseAnswer
import org.json.JSONObject

/** One way to a host for a close: blocks, tells its argument once the host has the close, then returns the answer. */
typealias CloseWay=(received:()->Unit)->CloseAnswer

/**
 * The closes no host has yet. The app keeps its process while there is one: the owner may swipe it away right after
 * Close game, and the host must still hear it. Main thread only.
 */
object ClosesUnderway {
 /** Set by the phone: the game that is being closed when the first close starts, null when the last one was received or given up. */
 var changed:((game:String?)->Unit)?=null
 private var count=0
 internal fun begin(game:String){if(count++==0)changed?.invoke(game)}
 internal fun end(){if(--count==0)changed?.invoke(null)}
}

/**
 * Closes the game running on [host], whichever device shows it: over [live], the session that plays it here, or without one
 * or when that is gone, over a connection of its own. [done] gets null or why it failed, on the main thread, only once the
 * game is down. Call on the main thread.
 */
fun closeGame(host:PairedHost,game:String,live:CloseWay?=null,done:(String?)->Unit){
 val main=Handler(Looper.getMainLooper())
 ClosesUnderway.begin(game)
 Thread({
  val answer=closeOver(listOfNotNull(live,ownConnection(host))){main.post(ClosesUnderway::end)}
  main.post{done(closeFailure(host,answer))}
 },"mygs-close-game").start()
}
/** The host left this device's list: [live] is still ended, as nothing else holds its connection any more. */
fun closeUnpaired(live:CloseWay?,done:(String?)->Unit){
 if(live!=null)Thread({runCatching{live{}}},"mygs-close-game").start()
 done("The host is no longer paired")
}
private fun ownConnection(host:PairedHost):CloseWay={received->MygsReceiverSession(host.address,host.certificate).closeGame(received)}

/** Tries [ways] in turn until the host has the close; [settled] runs once: then, or when none got through. */
internal fun closeOver(ways:List<CloseWay>,settled:()->Unit):CloseAnswer {
 var told=false
 fun tell(){if(!told){told=true;settled()}}
 for(way in ways){
  val answer=runCatching{way(::tell)}.getOrNull()?:continue
  if(answer.received){tell();return answer}
 }
 tell()
 return CloseAnswer(false)
}

/**
 * Why a close failed. A close the host has but has not answered in time is not a failure: it answers only once the game is
 * down, which can take long; the library's next answers show a game that still runs. One it never got is.
 */
internal fun closeFailure(host:PairedHost,answer:CloseAnswer):String? =
 if(!answer.received)"${host.name} did not answer"
 else answer.reply?.let{runCatching{JSONObject(it)}.getOrNull()}?.let{failure(host,it,"The game could not be closed")}
