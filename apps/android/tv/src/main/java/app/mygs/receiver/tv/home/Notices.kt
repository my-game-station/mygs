package app.mygs.receiver.tv

import android.app.Notification
import android.app.PendingIntent
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.compositionLocalOf
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.core.asks.AskReads
import app.mygs.core.asks.HostNotice
import app.mygs.core.library.HostStatus
import app.mygs.core.updates.updateTitle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import app.mygs.core.asks.HostAsk
import app.mygs.ui.askTitle
import app.mygs.core.library.GameJob

/** Where a notification's one action goes (stage 2 design). */
enum class NoticeAction(val label:String){OPEN_APP("Open"),DEVICES("Review"),DOWNLOADS("Open"),
 /** A game ignores its pad: the host tries the next controller type (`POST .../<id>/try`). */
 TRY("Try"),
 /** A newer version of this app: it starts, and Downloads shows how far it is. */
 UPDATE("Update")}

/**
 * One item under the bell: a paired host's MyGS notification ([hostId], [hostItem]) or another app's Android
 * notification ([pkg]). [time] is unix ms; [needsYou] pins it first; [level] colours the bell's dot. [ask] is the id of
 * the host's question it carries, null for a plain notification.
 */
data class Notice(val key:String,val from:String,val title:String,val body:String,val time:Long,val needsYou:Boolean,
 val action:NoticeAction?,val hostId:String?=null,val hostItem:String?=null,val pkg:String?=null,val level:NoticeLevel=NoticeLevel.INFO,val ask:String?=null)

/** How urgent a notice is, least first: the bell's dot takes the most urgent unread one's colour. */
enum class NoticeLevel{INFO,WARNING,ERROR}
/** A host notification's `severity` (info, warning, error). */
internal fun hostLevel(severity:String?)=when(severity){"error"->NoticeLevel.ERROR;"warning"->NoticeLevel.WARNING;else->NoticeLevel.INFO}
/** An Android notification's urgency: an error, alarm or call, or an urgent channel, is red; a high-importance one amber. */
internal fun androidLevel(category:String?,importance:Int)=when{
 category==Notification.CATEGORY_ERROR||category==Notification.CATEGORY_ALARM||category==Notification.CATEGORY_CALL||importance>=android.app.NotificationManager.IMPORTANCE_MAX->NoticeLevel.ERROR
 importance>=android.app.NotificationManager.IMPORTANCE_HIGH->NoticeLevel.WARNING
 else->NoticeLevel.INFO
}
/** The bell's dot: the most urgent unread notice's level; null with nothing unread. */
internal fun dotLevel(shown:List<Notice>,seenAt:Long)=shown.filter{it.time>seenAt}.maxOfOrNull{it.level}
/** The same with the questions that wait, by when each came ([asked]): one is no more urgent than a host's plain request. */
internal fun unreadLevel(shown:List<Notice>,asked:List<Long>,seenAt:Long)=listOfNotNull(dotLevel(shown,seenAt),NoticeLevel.INFO.takeIf{asked.any{it>seenAt}}).maxOrNull()
/** A dot's colour by level: accent blue, amber, red. */
internal fun levelColor(level:NoticeLevel)=when(level){NoticeLevel.INFO->Tv.Accent;NoticeLevel.WARNING->Tv.Warn;NoticeLevel.ERROR->Tv.Danger}

/** A host notification's action kind, as `GET /mygs/v1/notifications` names it, to the TV screen that answers it. */
internal fun hostAction(kind:String?,needsYou:Boolean):NoticeAction?=when(kind){
 "open_game","open_job"->NoticeAction.DOWNLOADS
 // usb_forward: hosts from before questions had an id still send it.
 "pair_request","group_join_offer","usb_forward"->NoticeAction.DEVICES
 "try_controller"->NoticeAction.TRY
 else->null
}

/** An open question as the screensaver counts it: one more that waits for the owner. */
internal fun askNotice(a:HostAsk)=Notice("ask:${a.key}",a.host,askTitle(a),"",a.ask.created,true,null,hostId=a.hostId,ask=a.ask.id)
/** Which notices still get a banner, each once: those that ask for something or say what the TV did, newer than [since] (what was there at the start is not news). */
internal class BannerQueue(private val since:Long){
 private val told=HashSet<String>()
 private fun waiting(l:List<Notice>)=l.filter{(it.needsYou||it.hostId!=null&&it.action!=null||it.key.startsWith("tv:"))&&it.time>since&&it.key !in told}
 fun next(l:List<Notice>)=waiting(l).firstOrNull()?.also{told+=it.key}
 /** One that came after [shown], to take its place at once; an older one waits its turn. */
 fun newer(l:List<Notice>,shown:Notice)=waiting(l).firstOrNull{it.time>shown.time}?.also{told+=it.key}
 /** Seen in the open list. */
 fun read(l:List<Notice>){waiting(l).mapTo(told){it.key}}
}

/** A host's notification as the bell lists it. */
internal fun hostNotice(n:HostNotice)=Notice("host:${n.hostId}:${n.id}",n.host,n.title,n.body,n.time,n.needsYou,hostAction(n.action,n.needsYou),
 hostId=n.hostId,hostItem=n.id,level=hostLevel(n.severity),ask=n.ask)

/**
 * What the bell lists besides the questions: needs-you items first, then newest first, without host items dismissed on
 * this TV and without a question's own notification (the question itself is listed). An app's
 * notification leaves when Android cancels it; an app key an older build remembered no longer hides a new post.
 */
internal fun shownNotices(items:List<Notice>,dismissed:Collection<String>):List<Notice>{
 val gone=dismissed.toHashSet()
 return items.filter{it.ask==null&&(it.hostId==null||it.key !in gone)}.sortedWith(compareByDescending<Notice>{it.needsYou}.thenByDescending{it.time})
}
/** The Downloads tab's dot: a job is running, queued or waiting to retry. */
internal fun downloadsActive(jobs:List<GameJob>)=jobs.any{it.state=="running"||it.state=="queued"||it.state=="waiting_retry"}
/** "now", "5 min", "3 h", "2 d": how long ago, in one short word. */
internal fun noticeAge(time:Long,now:Long):String{
 val m=((now-time)/60_000).coerceAtLeast(0)
 return when{m<1->"now";m<60->"$m min";m<24*60->"${m/60} h";else->"${m/(24*60)} d"}
}

/** Android's notifications, kept by [NoticeListener] while notification access is granted. */
object AndroidNotices{
 val items=MutableStateFlow<List<Notice>>(emptyList())
 /** Each listed notification's tap action, by key: Open sends it. */
 val intents=java.util.concurrent.ConcurrentHashMap<String,PendingIntent>()
 @Volatile var listener:NoticeListener?=null
 /** The hosts' notifications as the launcher last read them, for the screensaver (which polls nothing). */
 @Volatile var lastHost:List<Notice> = emptyList()
 fun granted(context:android.content.Context)=android.provider.Settings.Secure.getString(context.contentResolver,"enabled_notification_listeners")
  ?.split(':')?.any{it.substringBefore('/')==context.packageName}==true
}

/** Reads other apps' notifications for the bell and the app badges. Ongoing ones (music, downloads) and group summaries are left out. */
class NoticeListener:NotificationListenerService(){
 /** App names by package, kept across refreshes: each lookup is two binder calls. */
 private val labels=java.util.concurrent.ConcurrentHashMap<String,String>()
 override fun onListenerConnected(){AndroidNotices.listener=this;refresh()}
 override fun onListenerDisconnected(){if(AndroidNotices.listener===this)AndroidNotices.listener=null;AndroidNotices.items.value=emptyList()}
 override fun onNotificationPosted(sbn:StatusBarNotification?){
  // A left-out one (a download's progress, posted many times a second) changes nothing unless it was listed before.
  if(sbn!=null&&leftOut(sbn)&&AndroidNotices.items.value.none{it.key=="android:${sbn.key}"})return
  refresh()
 }
 override fun onNotificationRemoved(sbn:StatusBarNotification?)=refresh()
 private fun leftOut(sbn:StatusBarNotification)=sbn.packageName==packageName||sbn.isOngoing||!sbn.isClearable||sbn.notification.flags and Notification.FLAG_GROUP_SUMMARY!=0
 private fun refresh(){
  val active=runCatching{activeNotifications}.getOrNull()?:return
  AndroidNotices.intents.clear()
  val ranking=runCatching{currentRanking}.getOrNull();val rank=NotificationListenerService.Ranking()
  AndroidNotices.items.value=active.mapNotNull{sbn->
   val n=sbn.notification
   if(leftOut(sbn))return@mapNotNull null
   val title=n.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString()?.takeIf{it.isNotBlank()}?:return@mapNotNull null
   val from=labels.getOrPut(sbn.packageName){runCatching{packageManager.getApplicationLabel(packageManager.getApplicationInfo(sbn.packageName,0)).toString()}.getOrDefault(sbn.packageName)}
   n.contentIntent?.let{AndroidNotices.intents[sbn.key]=it}
   val importance=if(ranking?.getRanking(sbn.key,rank)==true)rank.importance else android.app.NotificationManager.IMPORTANCE_DEFAULT
   Notice("android:${sbn.key}",from,title,n.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString().orEmpty(),sbn.postTime,false,NoticeAction.OPEN_APP,pkg=sbn.packageName,level=androidLevel(n.category,importance))
  }
 }
 fun dismiss(key:String)=runCatching{cancelNotification(key)}
}

/** Notices this TV posts itself ("tv:" keys): a finished uninstall. Kept until dismissed or the app restarts. */
object TvNotices {
 val items=MutableStateFlow<List<Notice>>(emptyList())
 fun post(key:String,from:String,title:String){
  items.value=(items.value.filter{it.key!=key}+Notice(key,from,title,"",System.currentTimeMillis(),false,null)).takeLast(20)
 }
 fun dismiss(key:String){items.value=items.value.filter{it.key!=key}}
 /** The one notice of a newer version of this app; null takes it away. */
 fun update(version:String?){
  items.value=items.value.filter{it.action!=NoticeAction.UPDATE}+
   listOfNotNull(version?.let{Notice("tv:update:$it","MyGS",updateTitle(it),NoticeAction.UPDATE.label,System.currentTimeMillis(),false,NoticeAction.UPDATE)})
 }
}

/** Everything the bell lists, shared by the bell, its cards, the banners and the badges. */
// Dynamic: a change recomposes only what reads it (the bell, badges, banner), not the whole tree under the app root.
val LocalNotices=compositionLocalOf<List<Notice>>{emptyList()}

/** The hosts online now, by id. Derived: a job's progress replaces the views every few seconds and recomposes no reader of this. */
@Composable
internal fun rememberOnline(app:TvApp)=remember(app){androidx.compose.runtime.derivedStateOf{app.model.views.filter{it.status==HostStatus.ONLINE}.map{it.host.id}}}

/**
 * The paired hosts' notifications and Android's (none in MyGS TV, which has no listener). [AskReads]
 * reads the hosts, their questions too, only while the app is in front.
 */
@Composable
fun rememberNotices(app:TvApp):List<Notice>{
 val android by AndroidNotices.items.collectAsState()
 val own by TvNotices.items.collectAsState()
 val served=app.hostNotices.items
 val host=remember(served){served.map(::hostNotice)}
 val asked=app.asks.open
 remember(host,asked){AndroidNotices.lastHost=host+asked.map(::askNotice)}
 val online by rememberOnline(app)
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 LaunchedEffect(Unit){lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){
  app.askReads.front()
  while(true){delay(AskReads.EVERY_MS);app.askReads.tick()}
 }}
 // A host that comes online, as all do a moment after a start, is read at once.
 LaunchedEffect(online){if(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))app.askReads.tick()}
 val dismissed=app.ui.settings.launcher.dismissedNotices
 return remember(host,android,own,dismissed){shownNotices(host+android+own,dismissed)}
}

/**
 * Dismiss: on the host for its own items, so the desktop agrees, and remembered here so it hides at once; in Android
 * for an app's, which drops it from the list. An app's key is not remembered: an app that posts again under the same id
 * would stay hidden.
 */
fun dismissNotice(app:TvApp,n:Notice){
 val hostId=n.hostId;val item=n.hostItem
 if(hostId!=null)app.ui.settings.launcher.dismissNotice(n.key)
 if(hostId!=null&&item!=null)DISMISSALS.launch{
  dismissOnHost({app.model.feature(hostId,"POST","/mygs/v1/notifications/${android.net.Uri.encode(item)}/dismiss")?.status}){app.ui.post{app.ui.settings.launcher.keepNotice(n.key)}}
 }
 else if(n.key.startsWith("tv:"))TvNotices.dismiss(n.key)
 else AndroidNotices.listener?.dismiss(n.key.removePrefix("android:"))
}

/** Clear all on a host that sleeps must not hold up the library's own requests, nor flood its connection. */
private val DISMISSALS=kotlinx.coroutines.CoroutineScope(Dispatchers.IO.limitedParallelism(3))
/** Sends a dismissal; [keep] when the host did not take it (404: it no longer has the item). Hidden for good here, every repeat under the same id would be missed. */
internal fun dismissOnHost(send:()->Int?,keep:()->Unit){val status=send();if(status==null||status !in 200..299&&status!=404)keep()}

/** A notification's action: an app's own tap action (or the app), or the launcher tab that answers a host's item. */
fun openNotice(app:TvApp,context:android.content.Context,n:Notice){
 when(n.action){
  NoticeAction.OPEN_APP->{
   // From Android 14 the launcher must lend its own right to start an activity from the background, or the start is
   // dropped while send() still returns normally.
   val opts=android.app.ActivityOptions.makeBasic().apply{
    if(android.os.Build.VERSION.SDK_INT>=34)setPendingIntentBackgroundActivityStartMode(android.app.ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED)
   }.toBundle()
   val sent=AndroidNotices.intents[n.key.removePrefix("android:")]?.let{runCatching{it.send(context,0,null,null,null,null,opts)}.isSuccess}==true
   if(!sent)n.pkg?.let{p->InstalledApps(context).launch(p)}
  }
  NoticeAction.DEVICES->app.nav.home(Tab.DEVICES)
  NoticeAction.DOWNLOADS->app.nav.home(Tab.DOWNLOADS)
  NoticeAction.UPDATE->{app.updates?.row()?.act?.invoke();app.nav.home(Tab.DOWNLOADS)}
  // The sheet closes on the press, so the request outlives it; a refusal leaves the item open.
  NoticeAction.TRY->{val hostId=n.hostId;val item=n.hostItem
   if(hostId!=null&&item!=null)kotlinx.coroutines.CoroutineScope(Dispatchers.IO).launch{
    app.model.feature(hostId,"POST","/mygs/v1/notifications/${android.net.Uri.encode(item)}/try")}}
  null->{}
 }
}

