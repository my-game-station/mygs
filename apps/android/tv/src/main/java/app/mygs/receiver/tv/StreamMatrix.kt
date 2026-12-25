package app.mygs.receiver.tv

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.util.Log
import androidx.core.content.ContextCompat
import androidx.lifecycle.lifecycleScope
import app.mygs.core.stream.MatrixRequest
import app.mygs.core.stream.Phase
import app.mygs.receiver.LatencyProfile
import app.mygs.receiver.PlayingDisplay
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONObject
import app.mygs.core.stream.FOLLOW_GAME
import app.mygs.core.stream.parseResolution
import app.mygs.core.stream.RESOLUTION_KEY
import app.mygs.receiver.DecoderOptions

/** The live request the overlay's Resolution row sends for [value] ("WxH" or "follow"), or null when it is not one. */
internal fun liveResolution(value:String):JSONObject?{
 val mode=if(value=="follow")FOLLOW_GAME else value.takeIf{parseResolution(it)!=null}?:return null
 return JSONObject().put(RESOLUTION_KEY,mode)
}

/** ADB's shell holds DUMP. Requests enter through the active TV activity and reuse its paired player. */
internal class StreamMatrix(private val activity:TvActivity,private val app:TvApp):BroadcastReceiver(){
 private var task:Job?=null
 private var active:MatrixRequest?=null
 private var launched=false
 private var restore:(()->Unit)?=null
 var display:JSONObject?=null;private set

 fun register(){
  ContextCompat.registerReceiver(activity,this,IntentFilter(ACTION),Manifest.permission.DUMP,null,ContextCompat.RECEIVER_EXPORTED)
 }

 override fun onReceive(context:Context,intent:Intent){
  if(intent.action!=ACTION)return
  // "list" logs what this TV can play, so a test run can pick a real game by id.
  if(intent.hasExtra("list")){
   for(title in app.model.titles)for(game in title.copies)
    Log.i("MygsMatrix","title id=${game.id} ready=${game.ready} running=${game.running} online=${app.model.online(game.hostId)} source=${game.source} name=${game.name}")
   Log.i("MygsMatrix","titles done")
   return
  }
  // "resolution" picks the Resolution row's value live, as the overlay does; "follow" is Follow the game.
  val resolution=intent.getStringExtra("resolution")
  if(resolution!=null){
   val values=liveResolution(resolution)
   if(values==null||active==null||!launched||!app.player.active)return
   val sent=app.player.applyLive(values)
   Log.i("MygsMatrix","MyGS matrix_resolution $resolution ${if(sent)"sent" else "refused"}")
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
   catch(error:RuntimeException){Log.w("MygsMatrix","Matrix receiver error",error);report(request,"failed receiver_error")}
   finally{if(active==request)stop()}
  }
 }

 private suspend fun run(request:MatrixRequest){
  val deadline=android.os.SystemClock.elapsedRealtime()+120_000
  fun findGame()=app.model.titles.firstNotNullOfOrNull{title->
   title.copies.firstOrNull{game->game.id==request.game&&(request.anyGame||game.name==SCENE)&&game.ready&&app.model.online(game.hostId)}
    ?.let{title to it}
  }
  var match=findGame()
  while(match==null&&android.os.SystemClock.elapsedRealtime()<deadline){
   delay(250)
   match=findGame()
  }
  val (title,game)=match?:return report(request,"failed game_unavailable")
  val host=app.model.host(game.hostId)?:return report(request,"failed host_unavailable")
  // The previous run's stream and game may still be closing; give them time before calling it busy.
  val idleBy=android.os.SystemClock.elapsedRealtime()+45_000
  while((app.player.active||findGame()?.second?.running==true)&&android.os.SystemClock.elapsedRealtime()<idleBy)delay(500)
  if(app.player.active||findGame()?.second?.running==true)return report(request,"failed busy")
  val offered=runCatching{
   @Suppress("DEPRECATION")
   val screen=if(android.os.Build.VERSION.SDK_INT>=30)activity.display else activity.windowManager.defaultDisplay
   val codec=checkNotNull(request.preferences.codec.wire)
   if(screen==null||!PlayingDisplay.canDecode(codec,false,request.width,request.height,request.fps))null
   else PlayingDisplay.probe(activity,screen,request.preferences,request.width to request.height,request.fps)
     ?.put("codecs",org.json.JSONArray(listOf(codec)))?.apply{request.mediaEncryption?.let{put("media_encryption",it)}}
  }.getOrNull()?:return report(request,"unsupported decoder")
  display=offered
  launched=true
  // The player screen reads these from Settings; the run sets them and stop() puts the owner's back.
  val s=app.ui.settings
  app.playSettings=s
  val (latency,pacing,refresh)=listOf(s.latency,s.framePacing,s.matchRefreshMode)
  val rate=DecoderOptions.operatingRate
  restore={s.changeLatency(latency);s.changeFramePacing(pacing);s.changeMatchRefresh(refresh);DecoderOptions.operatingRate=rate}
  s.changeLatency(request.saved["latency"]?:"low")
  request.saved["frame_pacing"]?.let(s::changeFramePacing)
  request.saved["match_refresh"]?.let{s.changeMatchRefresh(if(it=="on")"match" else "off")}
  // Not a setting any more: the matrix still measures it.
  request.saved["decoder_operating_rate"]?.let{DecoderOptions.operatingRate=it=="on"}
  report(request,"starting")
  val before=app.player.phase
  // A matrix run has no restart: its picture is the run's own, not Settings'.
  app.player.relaunch=null
  app.player.start(host,title,game,offered,latency=LatencyProfile.parse(s.latency),matrixDiagnostics=true)
  while(android.os.SystemClock.elapsedRealtime()<deadline){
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
  val end=android.os.SystemClock.elapsedRealtime()+request.duration*1000L
  while(android.os.SystemClock.elapsedRealtime()<end){
   if(app.player.phase !is Phase.Playing)return report(request,"failed stream_ended")
   delay(minOf(250,(end-android.os.SystemClock.elapsedRealtime()).coerceAtLeast(0)))
  }
  report(request,"done")
 }

 private fun stop(){
  val game=active?.game
  val phase=app.player.phase
  if(launched&&phase is Phase.Playing&&phase.game.id==game)app.player.closeGame()
  if(launched&&phase is Phase.Starting&&phase.game.id==game)app.player.leave()
  if(launched&&phase is Phase.Asking&&phase.game.id==game)app.player.answer(false)
  val job=task
  restore?.invoke();restore=null
  task=null;active=null;display=null;launched=false
  job?.cancel()
 }

 fun unregister(){stop();activity.unregisterReceiver(this)}

 private fun report(request:MatrixRequest,result:String){Log.i("MygsMatrix","${request.token} $result")}
 companion object {
  private const val ACTION="app.mygs.receiver.STREAM_MATRIX"
  private const val SCENE="MyGS Test Scene"
 }
}
