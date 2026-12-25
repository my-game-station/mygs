package app.mygs.receiver.tv

import android.graphics.Rect
import android.media.tv.TvInputInfo
import android.util.Log
import android.view.Surface
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.snapshotFlow
import app.mygs.core.group.GroupController
import app.mygs.core.group.hosts
import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.*
import app.mygs.core.pads.PadReading
import app.mygs.core.stream.*
import app.mygs.receiver.FeatureResponse
import app.mygs.ui.LocalPadMonitor
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import app.mygs.receiver.BuildConfig

/**
 * Debug builds with test hooks only (`am start ... --ez mygs_tv_preview true`): made-up hosts ([PreviewHosts]) and
 * a made-up group ([PreviewGroup]) in place of the real ones, so every screen can be looked at on an emulator. No real host is
 * asked: the addresses are documentation ones. `--es scene <name>`, one per start:
 * - nothing: a library in a group, some games playing elsewhere; every game has a page, Castle Quest a full one
 * - library: `empty`, `loading`, `dark` (no host ever answered), `offline`, `away` (one host gone, one never seen), `revoked`
 * - group: `nobody`, `alone`, `name`, `invited`, `join`, `asking`, `refused`, `removed`
 * - `downloads`, `needs` (Download asks for an extension), `refuse` (hosts refuse every change), `update` (a newer app)
 * - `pads`, `notices`, `banner` (after about 10 s), `inputs` (the Launcher's Inputs row)
 * - launch: `start`, `steps`, `updating`, `waiting`, `launcher`
 * - play, over a still picture: `stream`, `overlay`, `applying`, `reconnect`, `weak`, `poor`, `size`, `viewer`
 * - an ended game: `ended`, `quit`, `crashed`, `failed`, `cloud`, `nobackup`, `nobackupsync`, `nocloud`, `route`, `hiddencloud` (the game is filtered out)
 * - a failed job of Echo Woods, which is not installed: `leftuninstall`, `leftimport`, `leftrefused`, `leftretry`
 * - a host's question: see [PreviewAsks]
 */
object TvPreview {
 @JvmStatic fun fill(app:TvApp,scene:String?){runCatching{show(app,scene.orEmpty())}.onFailure{failed(scene,it)}}
 private fun failed(scene:String?,why:Throwable)=Log.e("MygsPreview","scene $scene",why)

 private fun show(app:TvApp,scene:String){
  val model=app.model
  val hosts=PreviewHosts(scene);val native=PreviewGroup(scene)
  val group=GroupController(native,"","TV","tv",{app.ui.post{it.run()}})
  // The model asks these instead of the network, keeps nothing for the next start and looks for no host that moved.
  val members:()->List<PairedHost> ={group.current()?.hosts().orEmpty().map{it.copy(quiet=it.id==PREVIEW_DEN)}}
  val call:(PairedHost,String)->FeatureResponse? =hosts::call
  val locate:(String,String,ByteArray,Long)->String={_,_,_,_->"{}"}
  set(model,"members",members);set(model,"call",call);set(model,"locateCall",locate);set(model,"kept",null)
  // As if just checked, so an answer is not followed by a native check of the address.
  @Suppress("UNCHECKED_CAST") val checked=field(LibraryModel::class.java,"checkedStatus").get(model) as MutableMap<String,Long>
  for(id in listOf(PREVIEW_DEN,PREVIEW_DECK))checked[id]=Long.MAX_VALUE/2
  app.group.onBackground();app.group=group
  group.onStatus={model.reload()}
  group.start();group.onForeground();model.reload()
  val scope=MainScope()
  PreviewAsks(PREVIEW_DEN,PREVIEW_DECK,::previewId).start(app,scene,scope)
  if(scene=="pads")pads(app,scope)
  if(scene=="inputs")inputs(app,scope)
  scope.launch{runCatching{
   when(scene){
    "removed"->{delay(3000);native.remove()}
    "notices"->notices(app)
    "offline","away","revoked"->{
     snapshotFlow{model.views}.first{v->v.count{it.libraryKnown}==2}
     // Its jobs are read just after its library.
     delay(1000)
     val gone=if(scene=="offline")setOf(PREVIEW_DEN,PREVIEW_DECK) else setOf(PREVIEW_DECK)
     hosts.dark+=gone;gone.forEach{model.lastContact.remove(it)}
     val views=state<List<HostView>>(LibraryModel::class.java,model,"views")
     views.value=views.value.map{v->if(v.host.id !in gone)v else if(scene=="revoked")v.copy(status=HostStatus.REMOVED,games=emptyList()) else v.copy(status=HostStatus.OFFLINE)}
     // Reads the titles again from the changed views.
     model.previewNowPlaying(model.nowPlaying)
    }
    in PLAYS->play(app,scene,scope)
    else->{}
   }
  }.onFailure{failed(scene,it)}}
 }

 // What a scene needs that no host sends.

 private fun pads(app:TvApp,scope:CoroutineScope){
  val local:()->List<PadRef.Local> ={listOf(PadRef.Local(9001,"Wireless Controller"),PadRef.Local(9002,"A controller with a very long product name from its maker"))}
  field(TvApp::class.java,"localPads").set(app,local)
  // Start test: some buttons down, a drifting stick, the other round its edge.
  scope.launch{
   var turn=0.0
   while(true){delay(50);if(app.padMonitor.capturing){
    turn+=0.1
    val r=PadReading(FloatArray(19){when(it){0,4,12->1f;6->0.6f;7->1f;else->0f}},floatArrayOf(Math.cos(turn).toFloat(),Math.sin(turn).toFloat(),0.09f,0.05f))
    state<PadReading>(LocalPadMonitor::class.java,app.padMonitor,"reading").value=r;app.padMonitor.test?.record(r)
   }}
  }
 }

 /** The emulator has no inputs, and each scan of its own says so again. */
 private fun inputs(app:TvApp,scope:CoroutineScope){
  val lists=app.homeLists?:return
  val made=listOf(HomeInput("p1","HDMI 1",true,1,TvInputInfo.TYPE_HDMI),HomeInput("p2","HDMI 2",false,2,TvInputInfo.TYPE_HDMI),
   HomeInput("p3","The console in the living room",true,3,TvInputInfo.TYPE_HDMI),HomeInput("p4","AV",false,104,TvInputInfo.TYPE_COMPOSITE),HomeInput("p5","Antenna",true,105,TvInputInfo.TYPE_TUNER))
  scope.launch{snapshotFlow{lists.inputs}.collect{if(it!=made)state<List<HomeInput>?>(HomeLists::class.java,lists,"inputs").value=made}}
 }

 private suspend fun notices(app:TvApp){
  TvNotices.post("tv:p1","Cedar","Iron Valley uninstalled")
  if(!BuildConfig.LAUNCHER)return
  // Other apps' notifications come from Android's own listener: the first app of the row stands for them, its badge too.
  val pkg=snapshotFlow{app.homeLists?.apps?.firstOrNull()}.first{it!=null}!!.pkg
  val now=System.currentTimeMillis()
  AndroidNotices.items.value=listOf("A new episode is out" to "Season 2, episode 4","Your recording is ready" to "","Three things you may like, in a line that is too long for one card" to "Because of what you watched last week, and the week before it.")
   .mapIndexed{i,(title,body)->Notice("android:p$i","Video app",title,body,now-(i+2)*3_600_000L,false,NoticeAction.OPEN_APP,pkg=pkg)}
 }

 private val PLAYS=setOf("start","steps","updating","waiting","launcher","stream","overlay","applying","reconnect","weak","poor","size","viewer",
  "ended","quit","crashed","failed","cloud","nobackup","nobackupsync","nocloud","route","hiddencloud")
 /** The player's state as a session would leave it: there is none, so nothing streams and the picture is drawn here. */
 private suspend fun play(app:TvApp,scene:String,scope:CoroutineScope){
  if(app.launcherReveal!=null)snapshotFlow{app.homePresented}.first{it}
  val title=snapshotFlow{app.model.titles.firstOrNull{it.name=="Castle Quest"}}.first{it!=null}!!
  snapshotFlow{app.shelfReady()}.first{it}
  delay(2000)
  val game=title.copies.first();val host=app.model.host(game.hostId)!!;val player=app.player
  fun phase(p:Phase){state<Phase>(StreamPlayer::class.java,player,"phase").value=p}
  fun steps(at:String,progress:Double?=null)=LaunchSteps("preparing",listOf("checking","starting_steam","signing_in","syncing_saves","starting_game","playing"),at,progress=progress).let{Phase.Starting(title,game,it.text,it)}
  /** Through a start first: the app goes back to the game as after a real one. */
  suspend fun end(message:String?,tone:EndTone,error:JSONObject?=null){
   phase(Phase.Starting(title,game,"Connecting"));delay(1500)
   val question=launchQuestion(error)
   phase(Phase.Ended(title,game,question?.title?:message,question=question,tone=tone,code=error?.optString("code")))
  }
  fun cloud(code:String,reason:String,vararg actions:String)=JSONObject().put("code",code).put("reason",reason).put("actions",JSONArray(actions.toList()))
  val conflict=cloud("cloud-conflict","","cloud-use-remote","cloud-use-local","cloud-local").put("backup",JSONArray(listOf("cloud-use-remote","cloud-use-local"))).put("choice",JSONObject()
   .put("account","Steam account …1234").put("local",JSONObject().put("saved",1_790_000_000).put("bytes",4_300_000).put("device","this host")).put("remote",JSONObject().put("saved",1_790_090_000).put("bytes",52_000)))
  when(scene){
   "start"->phase(Phase.Starting(title,game,"Connecting"))
   "steps"->phase(steps("syncing_saves"))
   "updating"->phase(steps("checking",0.42))
   "waiting"->phase(Phase.Asking(title,game,"game-waiting","Hollow Depths",host.name,previewId(1),"h"))
   "launcher"->phase(Phase.LauncherNeeded(title,game,launcherNeeded(JSONObject().put("code",LAUNCHER_REQUIRED).put("launcher",PreviewHosts.NEEDS))!!))
   "ended"->end(EndReason.adviceFor("network-lost"),EndTone.WARN)
   "quit"->end(EndReason.adviceFor("game-ended"),EndTone.NEUTRAL)
   "crashed"->end(EndReason.adviceFor("game-crashed"),EndTone.ERROR)
   "failed"->end(hostWords("",host.name,JSONObject().put("code","game-window-never-shown")),EndTone.ERROR)
   "cloud"->end(null,EndTone.ERROR,conflict)
   "nobackup"->end(null,EndTone.ERROR,JSONObject(conflict.toString()).put("reason","conflict_preservation_failed"))
   "nobackupsync"->end(null,EndTone.ERROR,cloud("cloud-unavailable","conflict_preservation_failed","cloud-retry","cloud-local"))
   "hiddencloud"->{libraryFilters=Filters(favorites=true);end(null,EndTone.ERROR,conflict)}
   "nocloud"->end(null,EndTone.ERROR,cloud("cloud-unavailable","","cloud-retry","cloud-local","cloud-steam"))
   "route"->end(null,EndTone.ERROR,cloud("route","","steam-client"))
   else->{
    app.playSettings=app.games.forGame(title,game)
    // The player's own seam for tests: a session's state without a session.
    StreamPlayer::class.java.declaredMethods.first{it.name.startsWith("adopt\$")&&it.parameterTypes.size==4}.apply{isAccessible=true}
     .invoke(player,1L,host,JSONObject(DISPLAY),game)
    player.relaunch={null}
    state<StreamSetup.SessionDisplay?>(StreamPlayer::class.java,player,"display").value!!.facts=StreamFacts("hevc",1920,1080,60,false,30_000)
    player.live?.seedPicture(player.facts!!)
    fun <T> put(name:String,value:T){state<T>(StreamPlayer::class.java,player,name).value=value}
    put("hostName",host.name);put("canType",true);put("liveCodec",true)
    put("perf",PerfSample(fps=59,mbps=28.4,decodeMs=4.1,presentMs=19.0,dropped=if(scene=="poor")9 else 0,droppedTotal=12,gapsTotal=1,latencyMs=if(scene=="weak")52.0 else 9.0,decoder="c2.made.hevc.decoder",lowFps=51.0,worstFrameMs=34.0,captureMs=2.4,hostMs=4.8,rttMs=6.0))
    put("hostStats",HostStats(23.0,54.0,"",87.0,71.0,"",9_100,24_576,12_600,32_768,60.0))
    if(scene=="viewer")field(StreamPlayer::class.java,"watching").setBoolean(player,true)
    phase(Phase.Playing(title,game))
    scope.launch{runCatching{picture(player)}.onFailure{failed(scene,it)}}
    delay(1000)
    when(scene){
     "overlay","viewer"->player.openMenu()
     "applying"->{player.openMenu();player.live?.begin(JSONObject().put("display.fps",60).put("speed",2))}
     "reconnect"->put("reconnecting",true)
     "size"->put("questionShown",ResolutionStatus("settings",2560 to 1440,1920 to 1080,true))
    }
   }
  }
 }
 /** Draws one picture on each surface the play screen gives. */
 private suspend fun picture(player:StreamPlayer){
  val surface=field(StreamPlayer::class.java,"surface");val image=PreviewHosts.drawing(4,1280,720,"")
  var drawn:Any?=null
  while(player.active){
   val s=surface.get(player) as? Surface
   if(s!=null&&s!==drawn&&s.isValid){val c=s.lockCanvas(null);c.drawBitmap(image,null,Rect(0,0,c.width,c.height),null);s.unlockCanvasAndPost(c);drawn=s}
   delay(200)
  }
 }
 private const val DISPLAY="""{"current":[1920,1080],"supported":[[3840,2160,60],[1920,1080,120]],"codecs":["h264","hevc"],"hdr":false,"bitrate_kbps":null,"adaptive_bitrate":true,"audio_codec":"opus","fec":true,"fec_adaptive":true}"""

 // The library and the player keep these to themselves: read by name here, so the app needs no seam for a debug build.
 private fun field(of:Class<*>,name:String)=of.getDeclaredField(name).apply{isAccessible=true}
 private fun set(model:LibraryModel,name:String,value:Any?)=field(LibraryModel::class.java,name).set(model,value)
 @Suppress("UNCHECKED_CAST") private fun <T> state(of:Class<*>,from:Any,name:String)=field(of,"$name\$delegate").get(from) as MutableState<T>
}
