package app.mygs.phone

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.SystemClock
import android.util.Log
import androidx.core.content.ContextCompat
import androidx.lifecycle.lifecycleScope
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.stream.MatrixRequest
import app.mygs.core.stream.Phase
import app.mygs.receiver.PlayingDisplay
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONObject

/**
 * The phone's stream test hook for an outside test driver, as the TV's StreamMatrix: "start" (a [MatrixRequest]) plays a game
 * through the phone's own Play with the run's picture, "stop" (its token) ends it, "list" logs the playable games.
 * Only ADB's shell holds DUMP, so no other app can send it. Built only with test hooks.
 */
internal class PhoneMatrix(private val activity:PhoneActivity,private val app:PhoneApp,private val play:(Title,Game,JSONObject)->Unit):BroadcastReceiver(){
 private var task:Job?=null
 private var active:MatrixRequest?=null
 private var launched=false

 fun register(){
  ContextCompat.registerReceiver(activity,this,IntentFilter(ACTION),Manifest.permission.DUMP,null,ContextCompat.RECEIVER_EXPORTED)
 }

 override fun onReceive(context:Context,intent:Intent){
  if(intent.action!=ACTION)return
  if(intent.hasExtra("list")){
   for(title in app.model.titles)for(game in title.copies)
    Log.i(TAG,"title id=${game.id} ready=${game.ready} running=${game.running} online=${app.model.online(game.hostId)} source=${game.source} name=${game.name}")
   Log.i(TAG,"titles done")
   return
  }
  val stop=intent.getStringExtra("stop")
  if(stop!=null){
   if(stop==active?.token)stop()
   return
  }
  val request=runCatching{MatrixRequest.parse(intent.getStringExtra("start")?:return)}.getOrNull()?:return
  if(active!=null){report(request,"failed busy");return}
  active=request
  task=activity.lifecycleScope.launch{
   try{run(request)}
   catch(error:kotlinx.coroutines.CancellationException){throw error}
   catch(error:RuntimeException){Log.w(TAG,"Matrix receiver error",error);report(request,"failed receiver_error")}
   finally{if(active==request)stop()}
  }
 }

 private suspend fun run(request:MatrixRequest){
  // The phone plays with its own and each game's settings; a run cannot change them.
  if(request.saved.isNotEmpty()||request.mediaEncryption!=null)return report(request,"unsupported saved_setting")
  val deadline=SystemClock.elapsedRealtime()+120_000
  fun findGame()=app.model.titles.firstNotNullOfOrNull{title->
   title.copies.firstOrNull{game->game.id==request.game&&(request.anyGame||game.name==SCENE)&&game.ready&&app.model.online(game.hostId)}
    ?.let{title to it}
  }
  var match=findGame()
  while(match==null&&SystemClock.elapsedRealtime()<deadline){delay(250);match=findGame()}
  val (title,game)=match?:return report(request,"failed game_unavailable")
  // The previous run's stream and game may still be closing; give them time before calling it busy.
  val idleBy=SystemClock.elapsedRealtime()+45_000
  while((app.player.active||findGame()?.second?.running==true)&&SystemClock.elapsedRealtime()<idleBy)delay(500)
  if(app.player.active||findGame()?.second?.running==true)return report(request,"failed busy")
  val offered=runCatching{
   @Suppress("DEPRECATION")
   val screen=if(android.os.Build.VERSION.SDK_INT>=30)activity.display else activity.windowManager.defaultDisplay
   val codec=checkNotNull(request.preferences.codec.wire)
   if(screen==null||!PlayingDisplay.canDecode(codec,request.preferences.hdr,request.width,request.height,request.fps))null
   else PlayingDisplay.probe(activity,screen,request.preferences,request.width to request.height,request.fps,PlayingDisplay.PHONE_RATES)
    ?.put("codecs",org.json.JSONArray(listOf(codec)))
  }.getOrNull()?:return report(request,"unsupported decoder")
  launched=true
  report(request,"starting")
  val before=app.player.phase
  play(title,game,offered)
  while(SystemClock.elapsedRealtime()<deadline){
   val phase=app.player.phase
   // The last run leaves Ended behind until this start replaces it.
   if((phase is Phase.Asking||phase is Phase.Ended)&&phase!==before)return report(request,"failed launch")
   val facts=app.player.facts
   if(phase is Phase.Playing&&facts!=null){
    if(!request.matches(facts))return report(request,"unsupported negotiated_mode")
    if(app.player.renderedFrameCount()>0)break
   }
   delay(100)
  }
  if(app.player.renderedFrameCount()==0L)return report(request,"failed startup_timeout")
  report(request,"playing")
  val end=SystemClock.elapsedRealtime()+request.duration*1000L
  while(SystemClock.elapsedRealtime()<end){
   if(app.player.phase !is Phase.Playing)return report(request,"failed stream_ended")
   delay(minOf(250,(end-SystemClock.elapsedRealtime()).coerceAtLeast(0)))
  }
  report(request,"done frames=${app.player.renderedFrameCount()}")
 }

 private fun stop(){
  val game=active?.game
  val phase=app.player.phase
  if(launched&&phase is Phase.Playing&&phase.game.id==game)app.player.closeGame()
  if(launched&&phase is Phase.Starting&&phase.game.id==game)app.player.leave()
  if(launched&&phase is Phase.Asking&&phase.game.id==game)app.player.answer(false)
  val job=task
  task=null;active=null;launched=false
  job?.cancel()
 }

 fun unregister(){stop();activity.unregisterReceiver(this)}

 private fun report(request:MatrixRequest,result:String){Log.i(TAG,"${request.token} $result")}
 companion object {
  const val ACTION="app.mygs.phone.STREAM_MATRIX"
  private const val TAG="MygsMatrix"
  private const val SCENE="MyGS Test Scene"
 }
}
