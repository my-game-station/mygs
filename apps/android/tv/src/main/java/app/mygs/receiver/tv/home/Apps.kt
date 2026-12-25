package app.mygs.receiver.tv

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.drawable.Drawable
import android.net.Uri
import android.provider.Settings
import android.view.KeyEvent
import androidx.core.content.pm.PackageInfoCompat
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow

/** A launchable app on the Apps row: [tv] when it has a TV entry, [removable] when the owner can uninstall it (not a system app). */
data class HomeApp(val pkg:String,val label:String,val tv:Boolean=true,val removable:Boolean=true,
 val version:Long?=null,val updated:Long=0,val bannerRevision:Long=0)

/** Kept in private prefs so Home can show the same rows before PackageManager refreshes them. */
internal fun keepApps(apps:List<HomeApp>)=org.json.JSONArray().apply{
 apps.forEach{put(org.json.JSONArray(listOf(it.pkg,it.label,it.tv,it.removable,it.version,it.updated,it.bannerRevision)))}
}.toString()

internal fun restoreApps(saved:String?):List<HomeApp>?=saved?.let{
 runCatching{
  val rows=org.json.JSONArray(it)
  List(rows.length()){i->
   val row=rows.getJSONArray(i)
   HomeApp(row.getString(0),row.getString(1),row.getBoolean(2),row.getBoolean(3),
    if(row.isNull(4))null else row.getLong(4),row.optLong(5),row.optLong(6))
  }
 }.getOrNull()
}

/** A replacement keeps the old tile until Android announces the new package. */
internal fun changedPackage(action:String?,pkg:String?,replacing:Boolean)=
 pkg?.takeUnless{action==Intent.ACTION_PACKAGE_REMOVED&&replacing}

/** Keep an unchanged package's cache key even when another package sends a broadcast. */
internal fun refreshAppBanners(previous:List<HomeApp>,fresh:List<HomeApp>,changed:String?):List<HomeApp>{
 val old=previous.associateBy{it.pkg}
 return fresh.map{app->
  val before=old[app.pkg]
  val revision=if(before!=null&&before.version==app.version&&before.updated==app.updated)before.bannerRevision else 0L
  app.copy(bannerRevision=revision+if(app.pkg==changed)1 else 0)
 }
}

/** The Apps row: the saved order first, then apps not in it by name; hidden and uninstalled apps are left out. */
fun arrangeApps(installed:List<HomeApp>,order:List<String>,hidden:Set<String>):List<HomeApp>{
 val shown=installed.filter{it.pkg !in hidden}
 val byPkg=shown.associateBy{it.pkg}
 val saved=order.mapNotNull{byPkg[it]}
 val placed=saved.mapTo(HashSet()){it.pkg}
 return saved+shown.filter{it.pkg !in placed}.sortedWith(compareBy(String.CASE_INSENSITIVE_ORDER){it.label})
}

/**
 * [order] with [pkg] moved one place ([by] -1 or 1) past its neighbour in [visible] (the row as shown, filtered or
 * searched), held inside the row; an unknown package changes nothing.
 */
fun moveApp(order:List<String>,pkg:String,by:Int,visible:List<String> =order):List<String>{
 val v=visible.indexOf(pkg);if(v<0||pkg !in order)return order
 val past=visible.getOrNull(v+by)?:return order
 val rest=order.filter{it!=pkg}.toMutableList()
 val t=rest.indexOf(past);if(t<0)return order
 rest.add(if(by>0)t+1 else t,pkg)
 return rest
}

/** What a key does to an app being moved: carry it, put it down where it is (A), or put it back where it started (B). */
enum class MoveKey { LEFT, RIGHT, PUT, CANCEL, OTHER }
fun moveKey(keyCode:Int)=when(keyCode){
 KeyEvent.KEYCODE_DPAD_LEFT->MoveKey.LEFT
 KeyEvent.KEYCODE_DPAD_RIGHT->MoveKey.RIGHT
 KeyEvent.KEYCODE_DPAD_CENTER,KeyEvent.KEYCODE_ENTER,KeyEvent.KEYCODE_NUMPAD_ENTER,KeyEvent.KEYCODE_BUTTON_A->MoveKey.PUT
 KeyEvent.KEYCODE_BACK,KeyEvent.KEYCODE_BUTTON_B,KeyEvent.KEYCODE_ESCAPE->MoveKey.CANCEL
 else->MoveKey.OTHER
}

/** Whether [pkg] is in the apps of the Launcher [self]: every installed app but the Launcher itself, MyGS TV too. */
fun showsApp(pkg:String,self:String)=pkg!=self

/** The TV's launchable apps, read from the package manager. */
class InstalledApps(private val context:Context){
 private val pm=context.packageManager

 fun list():List<HomeApp>{
  fun query(category:String)=pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(category),0)
  // TV apps first; a phone app with no TV entry still shows, opened by its normal entry.
  val seen=HashSet<String>()
  val tv=query(Intent.CATEGORY_LEANBACK_LAUNCHER)
  return (tv+query(Intent.CATEGORY_LAUNCHER)).mapIndexedNotNull{i,r->
   val pkg=r.activityInfo.packageName
   val system=r.activityInfo.applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_SYSTEM!=0
   if(!showsApp(pkg,context.packageName)||!seen.add(pkg))null else {
    val info=runCatching{pm.getPackageInfo(pkg,0)}.getOrNull()
    HomeApp(pkg,r.loadLabel(pm).toString(),i<tv.size,!system,info?.let(PackageInfoCompat::getLongVersionCode),info?.lastUpdateTime?:0)
   }
  }
 }

 /** The app's TV banner, else its icon. */
 fun banner(pkg:String):Drawable? =runCatching{pm.getApplicationBanner(pkg)?:pm.getApplicationIcon(pkg)}.getOrNull()

 fun launch(pkg:String){(pm.getLeanbackLaunchIntentForPackage(pkg)?:pm.getLaunchIntentForPackage(pkg))?.let{start(it)}}
 fun info(pkg:String)=start(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,Uri.parse("package:$pkg")))
 /** Android's own confirm dialog: a launcher never removes an app by itself. */
 fun uninstall(pkg:String)=start(Intent(Intent.ACTION_DELETE,Uri.parse("package:$pkg")))
 private fun start(i:Intent){runCatching{context.startActivity(i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))}}

 /** Fires when an app is installed, removed or changed, so the row follows without a restart. */
 val changes:Flow<String?> =callbackFlow{
  val receiver=object:BroadcastReceiver(){override fun onReceive(c:Context,i:Intent){
   changedPackage(i.action,i.data?.schemeSpecificPart,i.getBooleanExtra(Intent.EXTRA_REPLACING,false))?.let{trySend(it)}
  }}
  val filter=IntentFilter().apply{addAction(Intent.ACTION_PACKAGE_ADDED);addAction(Intent.ACTION_PACKAGE_REMOVED);addAction(Intent.ACTION_PACKAGE_CHANGED);addDataScheme("package")}
  context.registerReceiver(receiver,filter)
  trySend(null)
  awaitClose{context.unregisterReceiver(receiver)}
 }.buffer(Channel.UNLIMITED)
}
