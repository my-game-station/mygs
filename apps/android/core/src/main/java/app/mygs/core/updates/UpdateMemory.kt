package app.mygs.core.updates

import android.content.SharedPreferences

/** After a good answer while the app stays open, when it is opened or comes back to the front, and after a failure. */
internal const val CHECK_MS=3*60*60*1000L
internal const val OPENED_MS=30*60*1000L
internal const val RETRY_MS=15*60*1000L
/** A version that was told is told again after this long. */
internal const val REMIND_MS=24*60*60*1000L

/** When the public list was last read and what it held, kept over a restart of the app. Times are the clock's, in ms. */
internal class UpdateMemory(private val prefs:SharedPreferences){
 private var failed=0L
 /** [opened]: the app was just opened or came back, so it looks again sooner. At once when the clock was set back. */
 fun due(now:Long,opened:Boolean)=now-prefs.getLong("checked",0) !in 0 until (if(opened)OPENED_MS else CHECK_MS)&&now-failed !in 0 until RETRY_MS
 fun failed(now:Long){failed=now}
 fun good(now:Long,found:ReleaseFile?){
  failed=0
  prefs.edit().putLong("checked",now).putString("version",found?.version).putString("sha256",found?.sha256).apply()
 }
 /** The kept release for [app]; none once [installed] has reached it. */
 fun found(app:String,installed:String)=keptRelease(app,prefs.getString("version",null).orEmpty(),prefs.getString("sha256",null).orEmpty(),installed)
}

/** How the update stands; [STOPPED] ended without one, and why is in its words. */
internal enum class UpdateStep{READY,ALLOW,DOWNLOAD,CONFIRM,STOPPED}

/** The update on top of Downloads: its [title], a line under it, how far the download is, and what its button says; no [button] while the update runs. */
data class UpdateRow(val title:String,val note:String?,val percent:Int?=null,val button:String?=null,val stopped:Boolean=false,val act:(()->Unit)?=null)
fun updateTitle(version:String)="MyGS $version is available"
/** [status] says how far a running update is or why it stopped, as in About. */
internal fun updateRow(version:String,installed:String?,step:UpdateStep,status:String?,percent:Int,act:()->Unit)=when(step){
 UpdateStep.READY->UpdateRow(updateTitle(version),installed?.let{"You have $it"},button="Update now",act=act)
 UpdateStep.ALLOW->UpdateRow(updateTitle(version),status)
 UpdateStep.DOWNLOAD->UpdateRow("Updating MyGS to $version",status,percent)
 UpdateStep.CONFIRM->UpdateRow("MyGS $version is ready",status)
 UpdateStep.STOPPED->UpdateRow(updateTitle(version),status,button="Try again",stopped=true,act=act)
}

/** Says each version once, and again a day later while it waits; kept over a restart of the app. */
internal class UpdateNews(private val prefs:SharedPreferences) {
 /** The version to tell now; null when it was told within a day, or while [quiet]. */
 fun next(version:String,quiet:Boolean,now:Long):String? =
  version.takeIf{!quiet&&(it!=prefs.getString("told",null)||now-prefs.getLong("toldAt",0) !in 0 until REMIND_MS)}?.also{seen(it,now)}
 /** Told, or seen where the person asked for it. */
 fun seen(version:String,now:Long){prefs.edit().putString("told",version).putLong("toldAt",now).apply()}
}
