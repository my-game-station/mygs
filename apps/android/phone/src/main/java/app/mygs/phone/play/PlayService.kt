package app.mygs.phone.play

import app.mygs.ui.tr
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import app.mygs.phone.PhoneActivity

/**
 * Android ends an app whose service it started for the foreground when that service is stopped before it got there. So
 * a stop meanwhile (a start the host refuses at once) waits until the service has shown its notification. Main thread only.
 */
internal class OwedForeground {
 private var owed=false;private var stopping=false
 fun start(){owed=true;stopping=false}
 /** Whether the service may be stopped now; otherwise [met] says so once it is in the foreground. */
 fun stop():Boolean{stopping=owed;return !owed}
 /** The service is in the foreground, or never will be; true when it was to stop meanwhile. */
 fun met():Boolean{owed=false;return stopping.also{stopping=false}}
}

/** What the service runs for: a game or a join that plays, or a close no host has yet. Main thread only. */
internal class ServiceNeed {
 var play=false;var close=false
 val any get()=play||close
}

/**
 * Keeps the phone's app running while a game plays, or while the phone plays a host's game as a controller (a join), and the owner is elsewhere (Home, the notification shade, a
 * call), with a notification that returns to the game or closes it (from the owner's MygsStreamService). The
 * stream itself stays with the activity's [PhonePlayer]; the screen turning off leaves the stream, so the host's
 * disconnect grace starts. A join stays through Home and the lock screen; its notification's Leave ends it.
 * Started only while the activity shows and notifications are allowed. A close on its way to a host keeps it too ([hold]),
 * so swiping the app away right after Close game loses nothing.
 */
class PlayService:Service() {
 /** The playing stream, set by the activity: the notification's Close game, the screen turning off, the task swiped away. */
 interface Owner { fun closeGame();fun leave();fun leaveJoin() }
 /** This start is a join: the screen turning off keeps it. */
 private var joining=false

 private val screenOff=object:BroadcastReceiver(){override fun onReceive(c:Context?,i:Intent?){if(i?.action==Intent.ACTION_SCREEN_OFF&&!joining)owner?.leave()}}

 override fun onBind(intent:Intent?):IBinder?=null
 override fun onCreate(){
  super.onCreate()
  channel(this)
  if(Build.VERSION.SDK_INT>=33)registerReceiver(screenOff,IntentFilter(Intent.ACTION_SCREEN_OFF),RECEIVER_NOT_EXPORTED)
  else registerReceiver(screenOff,IntentFilter(Intent.ACTION_SCREEN_OFF))
 }
 override fun onStartCommand(intent:Intent?,flags:Int,startId:Int):Int {
  if(intent?.action==CLOSE){owner?.closeGame();return START_NOT_STICKY}
  if(intent?.action==LEAVE){owner?.leaveJoin();return START_NOT_STICKY}
  val game=intent?.getStringExtra(GAME)
  if(game==null){stopSelf();return START_NOT_STICKY}
  joining=intent.getBooleanExtra(JOIN,false)
  val holding=intent.getBooleanExtra(HOLD,false)
  try{
   val shown=if(holding)closing(game) else notification(game,intent.getStringExtra(HOST)?:"",joining)
   if(Build.VERSION.SDK_INT>=29)startForeground(ID,shown,ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
   else startForeground(ID,shown)
   starting=false
   up=true
   if(owed.met())stopSelf() else if(!holding)running=true
  }catch(_:RuntimeException){owed.met();running=false;starting=false;stopSelf()}
  return START_NOT_STICKY
 }
 /** Android wants one; it shows it only after ten seconds, long after a host has the close. */
 private fun closing(game:String)=Notification.Builder(this,CHANNEL).setSmallIcon(android.R.drawable.ic_media_play).setContentTitle(tr("Closing $game")).setCategory(Notification.CATEGORY_SERVICE).build()
 private fun notification(game:String,host:String,join:Boolean):Notification {
  val flags=PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
  val back=PendingIntent.getActivity(this,0,Intent(this,PhoneActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP),flags)
  val close=PendingIntent.getService(this,1,Intent(this,PlayService::class.java).setAction(if(join)LEAVE else CLOSE),flags)
  return Notification.Builder(this,CHANNEL)
   .setSmallIcon(android.R.drawable.ic_media_play)
   .setContentTitle(tr(if(join)"Playing $game as a controller on $host" else "$game is running"))
   .setContentText(tr(if(join)"Return to the controller or leave the game." else "Running on $host"))
   .setOngoing(true).setOnlyAlertOnce(true).setCategory(Notification.CATEGORY_SERVICE)
   .setVisibility(Notification.VISIBILITY_PRIVATE).setContentIntent(back)
   .addAction(Notification.Action.Builder(null,tr("Return"),back).build())
   .addAction(Notification.Action.Builder(null,tr(if(join)"Leave" else "Close game"),close).build())
   .apply{if(Build.VERSION.SDK_INT>=31)setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)}
   .build()
 }
 // Swiping MyGS away leaves the stream; the host keeps the game for its grace period.
 override fun onTaskRemoved(rootIntent:Intent?){if(joining)owner?.leaveJoin() else owner?.leave();super.onTaskRemoved(rootIntent)}
 override fun onDestroy(){up=false;running=false;starting=false;unregisterReceiver(screenOff);super.onDestroy()}

 companion object {
  private const val CHANNEL="mygs_running_game"
  private const val CLOSE="app.mygs.phone.CLOSE_GAME"
  private const val LEAVE="app.mygs.phone.LEAVE_JOIN"
  private const val GAME="game";private const val HOST="host";private const val JOIN="join";private const val HOLD="hold"
  private const val ID=20
  /** Main thread only. */
  var owner:Owner?=null
  /** The service is in the foreground with its notification: leaving keeps the stream. */
  @Volatile var running=false;private set
  /** Asked to start and not yet in the foreground: leaving right after Play counts it as running. */
  @Volatile var starting=false;private set

  private fun channel(c:Context)=c.getSystemService(NotificationManager::class.java).createNotificationChannel(
   NotificationChannel(CHANNEL,tr("Running game"),NotificationManager.IMPORTANCE_LOW).apply{description=tr("Return to a game running on a host, or close it");setShowBadge(false)})
  /** Notifications are on for MyGS and for this channel. */
  fun allowed(c:Context):Boolean {
   val n=c.getSystemService(NotificationManager::class.java)
   channel(c)
   return n.areNotificationsEnabled()&&n.getNotificationChannel(CHANNEL)?.importance!=NotificationManager.IMPORTANCE_NONE
  }
  /** Call while the activity shows; false when notifications are off, so leaving must disconnect. */
  fun start(c:Context,game:String,host:String,join:Boolean=false):Boolean {
   if(!allowed(c))return false
   need.play=true;owed.start()
   starting=runCatching{c.startForegroundService(Intent(c,PlayService::class.java).putExtra(GAME,game).putExtra(HOST,host).putExtra(JOIN,join))}.isSuccess
   if(!starting){owed.met();need.play=false}
   return starting
  }
  fun stop(c:Context){need.play=false;running=false;starting=false;letGo(c)}
  /** Keeps the app's process while [game]'s close is on its way to its host; null lets go. It needs no notification of its own. */
  fun hold(c:Context,game:String?){
   need.close=game!=null
   if(game==null)return letGo(c)
   if(up||need.play)return
   owed.start()
   if(runCatching{c.startForegroundService(Intent(c,PlayService::class.java).putExtra(GAME,game).putExtra(HOLD,true))}.isFailure)owed.met()
  }
  private fun letGo(c:Context){if(!need.any&&owed.stop())c.stopService(Intent(c,PlayService::class.java))}
  private val need=ServiceNeed()
  /** The service is in the foreground, for whatever reason. */
  @Volatile private var up=false
  private val owed=OwedForeground()
 }
}
