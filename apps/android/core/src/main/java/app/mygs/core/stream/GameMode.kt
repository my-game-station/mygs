package app.mygs.core.stream

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch

data class AppFacts(val pkg:String,val system:Boolean)

object GameMode {
 private var stopping:Job?=null

 fun stoppable(apps:List<AppFacts>,self:String,home:String?,ime:String?):List<String> =
  apps.filterNot{it.system||it.pkg==self||it.pkg==home||it.pkg==ime}.map{it.pkg}.distinct()

 fun enter(context:Context) {
  stopping?.cancel()
  val app=context.applicationContext
  stopping=CoroutineScope(Dispatchers.IO).launch { stopBackgroundApps(app) }
 }

 private fun CoroutineScope.stopBackgroundApps(context:Context) {
  // Android 14 ignores killBackgroundProcesses for other packages.
  if(Build.VERSION.SDK_INT>=Build.VERSION_CODES.UPSIDE_DOWN_CAKE){Log.i("MygsPlayback","game_mode kill skipped sdk=${Build.VERSION.SDK_INT}");return}
  val packages=context.packageManager
  val home=packages.resolveActivity(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME),PackageManager.MATCH_DEFAULT_ONLY)
   ?.activityInfo?.packageName
  val ime=Settings.Secure.getString(context.contentResolver,Settings.Secure.DEFAULT_INPUT_METHOD)
   ?.substringBefore('/')?.takeIf{it.isNotEmpty()}
  val systemFlags=ApplicationInfo.FLAG_SYSTEM or ApplicationInfo.FLAG_UPDATED_SYSTEM_APP
  val apps=listOf(Intent.CATEGORY_LAUNCHER,Intent.CATEGORY_LEANBACK_LAUNCHER).flatMap{category->
   packages.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(category),0).map{
    val app=it.activityInfo.applicationInfo
    AppFacts(app.packageName,app.flags and systemFlags != 0)
   }
  }
  val activity=context.getSystemService(ActivityManager::class.java)
  fun availableKb()=ActivityManager.MemoryInfo().also{activity.getMemoryInfo(it)}.availMem/1024
  val before=availableKb()
  // Android returns no process-exit status. Count the requests that returned without throwing.
  val requested=stoppable(apps,context.packageName,home,ime).filter{pkg->
   ensureActive()
   try {
    activity.killBackgroundProcesses(pkg)
    true
   } catch(_:SecurityException){
    false
   }
  }
  val after=availableKb()
  Log.i("MygsPlayback","game_mode requested=${requested.size} availableKb=$before->$after")
 }

 /** Android restarts background processes as needed. The activity restores its own work. */
 @Suppress("UNUSED_PARAMETER")
 fun leave(context:Context){
  stopping?.cancel()
  stopping=null
 }
}
