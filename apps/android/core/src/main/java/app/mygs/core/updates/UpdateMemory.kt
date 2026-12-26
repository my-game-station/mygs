package app.mygs.core.updates

import android.content.SharedPreferences

internal const val CHECK_MS=6*60*60*1000L
internal const val RETRY_MS=60*60*1000L

/** When the public list was last read and what it held, kept over a restart of the app. Times are the clock's, in ms. */
internal class UpdateMemory(private val prefs:SharedPreferences){
 private var failed=0L
 /** Six hours after a good answer, an hour after a failure; at once when the clock was set back. */
 fun due(now:Long)=now-prefs.getLong("checked",0) !in 0 until CHECK_MS&&now-failed !in 0 until RETRY_MS
 fun failed(now:Long){failed=now}
 fun good(now:Long,found:ReleaseFile?){
  failed=0
  prefs.edit().putLong("checked",now).putString("version",found?.version).putString("sha256",found?.sha256).apply()
 }
 /** The kept release for [app]; none once [installed] has reached it. */
 fun found(app:String,installed:String)=keptRelease(app,prefs.getString("version",null).orEmpty(),prefs.getString("sha256",null).orEmpty(),installed)
}

/** The update on top of Downloads: one line, what its button says, and its press ([act], null while the update runs). */
data class UpdateRow(val text:String,val button:String,val act:(()->Unit)?)
fun updateTitle(version:String)="MyGS $version is available"
/** [status] is how far the running update is, or how the last press ended. */
internal fun updateRow(version:String,status:String?,working:Boolean,act:()->Unit)=
 UpdateRow(status?:updateTitle(version),if(status!=null&&!working)"Try again" else "Update now",act.takeIf{!working})

/** Says each version once, from an opening of the app to the next. */
internal class UpdateNews {
 private var told:String?=null
 /** The version to tell now; null when it was told, or while [quiet]. */
 fun next(version:String,quiet:Boolean):String? = version.takeIf{!quiet&&it!=told}?.also{told=it}
 /** Seen where the person asked for it. */
 fun seen(version:String){told=version}
}
