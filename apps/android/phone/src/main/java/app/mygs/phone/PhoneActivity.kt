package app.mygs.phone

import app.mygs.ui.tr
import android.Manifest
import android.app.KeyguardManager
import android.content.pm.PackageManager
import android.hardware.input.InputManager
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.os.Handler
import android.os.PowerManager
import android.view.InputDevice
import app.mygs.core.stream.Phase
import app.mygs.ui.localPads
import android.media.AudioManager
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.os.Vibrator
import android.provider.Settings
import androidx.core.content.ContextCompat
import app.mygs.core.group.GroupController
import app.mygs.core.group.NativeGroup
import app.mygs.core.group.cleanDeviceName
import app.mygs.core.group.deviceKind
import app.mygs.core.group.hosts
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.WindowManager
import android.widget.Toast
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import app.mygs.core.stream.DeviceStream
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import app.mygs.core.launch.await
import app.mygs.core.library.LibraryModel
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.GameStreamSettings
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.virtual.ControllerChoice
import app.mygs.phone.game.defaultController
import app.mygs.phone.play.PanelHandlePreferences
import app.mygs.phone.play.PhonePlayer
import app.mygs.phone.play.padSettings
import app.mygs.phone.devices.JoinPick
import app.mygs.phone.devices.JoinPlayer
import app.mygs.phone.play.PlayService
import app.mygs.receiver.HapticSettings
import app.mygs.receiver.LatencyProfile
import app.mygs.receiver.StreamWifiLock
import app.mygs.ui.Cue
import app.mygs.ui.PlayingDisplayProbe
import app.mygs.core.stream.GameMode
import app.mygs.core.stream.StreamSetup
import app.mygs.core.virtual.VirtualControllers
import app.mygs.receiver.AndroidHaptics
import app.mygs.receiver.HapticRouter
import app.mygs.ui.ArtCache
import app.mygs.ui.LocalPadMonitor
import app.mygs.ui.Sounds
import app.mygs.core.start.StartLog
import app.mygs.core.library.LibrarySnapshot
import app.mygs.ui.MenuKeys
import app.mygs.phone.library.libraryPage
import app.mygs.core.art.ArtKind
import app.mygs.core.settings.HostGameValues
import app.mygs.core.updates.ClientUpdates
import app.mygs.ui.R as MygsR
import app.mygs.core.updates.ReleaseSource
import app.mygs.core.join.ClosesUnderway
import app.mygs.ui.LanguageRoot
import app.mygs.core.launch.LinkKey
import app.mygs.core.launch.LinkTarget
import app.mygs.core.stream.StreamPlayer
import app.mygs.core.stream.restartAction
import app.mygs.phone.devices.fallback as mygsFallback
import app.mygs.core.launch.HomeEntry
import app.mygs.core.launch.LaunchLink
import app.mygs.receiver.NetworkWatch
import app.mygs.core.group.GroupAskHook
import app.mygs.receiver.InputCapture
import app.mygs.ui.localPadFamily
import app.mygs.receiver.StatsTap
import app.mygs.ui.TriggerKeys

/**
 * The phone app: one immersive landscape activity, wired like the TV's. While a game plays, [PlayService] keeps
 * the app running through Home, the shade and calls; the screen turning off, or leaving with notifications off,
 * leaves the stream (the host keeps the game for its grace period).
 */
class PhoneActivity:ComponentActivity(),InputManager.InputDeviceListener {
 private lateinit var app:PhoneApp
 private lateinit var inputManager:InputManager
 private var wifiLock:StreamWifiLock?=null
 private var gameModeActive=false
 private var focusRequest:AudioFocusRequest?=null
 /** Another app took the sound for good: no gain follows, so the window coming back asks again. */
 private var focusGone=false
 private val prefs by lazy{getSharedPreferences("play",MODE_PRIVATE)}
 internal val panelHandlePreferences by lazy { PanelHandlePreferences(prefs) }

 override fun onCreate(savedInstanceState:Bundle?){
  StartLog.once("create")
  // The first frame shows the kept libraries: their file is read while the window is set up.
  val kept=LibrarySnapshot(java.io.File(filesDir,"library.json")).also{Thread(it::read,"library-kept").start()}
  super.onCreate(savedInstanceState)
  MenuKeys.bit={app.player.input.menuBit(it)}
  volumeControlStream=AudioManager.STREAM_MUSIC
  // The starting picture is over: it never shows behind the pages.
  window.setBackgroundDrawableResource(MygsR.color.start_ground)
  // Draw under the notch; PhoneRoot pads by the cutout inset so nothing sits behind it.
  if(Build.VERSION.SDK_INT>=28)window.attributes=window.attributes.apply{layoutInDisplayCutoutMode=WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES}
  WindowCompat.setDecorFitsSystemWindows(window,false)
  // Upright the system's buttons lie on the page itself, without a grey strip of their own.
  if(Build.VERSION.SDK_INT>=29)window.isNavigationBarContrastEnforced=false
  @Suppress("DEPRECATION") run{window.navigationBarColor=android.graphics.Color.TRANSPARENT;window.statusBarColor=android.graphics.Color.TRANSPARENT}
  WindowInsetsControllerCompat(window,window.decorView).apply{hide(WindowInsetsCompat.Type.systemBars());systemBarsBehavior=WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE}
  val settings=ClientSettings(this)
  val sounds=Sounds(this).apply{enabled=settings.sounds;volume=settings.volume/100f}
  val post:(()->Unit)->Unit={block->runOnUiThread(block)}
  val name=cleanDeviceName(getSharedPreferences("group",MODE_PRIVATE).getString("name",null)
   ?:Settings.Global.getString(contentResolver,Settings.Global.DEVICE_NAME)?:Build.MODEL?:"Phone")
  val group=GroupController(NativeGroup,filesDir.absolutePath,name,deviceKind(resources.configuration.smallestScreenWidthDp),ContextCompat.getMainExecutor(this),
   saveName={getSharedPreferences("group",MODE_PRIVATE).edit().putString("name",it).apply()})
  val model=LibraryModel({group.current()?.hosts().orEmpty()},::withMulticast,post,kept,mergeScope=lifecycleScope,clientSettings=settings)
  StartLog.once("model","titles=${model.titles.size}")
  val art=ArtCache(this,model,ArtCache.phoneBytes(this))
  // The first page's kept covers, at the width the Library last drew them, are decoded while the rest of the start runs.
  val tilePx=prefs.getInt(TILE_PX,0)
  val first=if(tilePx>0)libraryPage(model) else emptyList()
  art.preload(first,ArtKind.COVER,tilePx,post)
  window.decorView.viewTreeObserver.addOnPreDrawListener(object:android.view.ViewTreeObserver.OnPreDrawListener{
   override fun onPreDraw():Boolean {
    window.decorView.viewTreeObserver.removeOnPreDrawListener(this)
    StartLog.once("first-frame","covers=${first.count{art.cached(it,ArtKind.COVER,tilePx)!=null}}/${first.size}")
    return true
   }
  })
  val haptics=HapticRouter(AndroidHaptics(getSystemService(Vibrator::class.java))){SystemClock.elapsedRealtime()}
  val player=PhonePlayer(haptics,{StreamSetup.attach(app.playSettings)},installId()){app.playSettings}
  // The library follows the group's hosts.
  group.onStatus={model.reload()}
  group.start()
  val joiner=JoinPlayer(haptics,installId())
  val games=GameStreamSettings(getSharedPreferences("game_settings",MODE_PRIVATE),getSharedPreferences("tv_settings",MODE_PRIVATE))
  @Suppress("DEPRECATION")
  val hostValues=HostGameValues(games,{h,m,p,b->model.feature(h,m,p,b)},model::submit,{ClientSettings.displayRate(windowManager.defaultDisplay.refreshRate,null)},post)
  app=PhoneApp(model,group,settings,VirtualControllers(this),art,player,sounds,LocalPadMonitor(),post,exit={finish()},startPlay=::play,joiner=joiner,startJoin=::join,
   games=games,hostValues=hostValues,
   seenAsks=prefs.getString(SEEN_ASKS,null)?.lines().orEmpty(),keepAsks={prefs.edit().putString(SEEN_ASKS,it.joinToString("\n")).apply()},
   say={Toast.makeText(this,tr(it),Toast.LENGTH_SHORT).show()})
  app.askMicrophone={askMicrophone()}
  // A finished job's one notice ("<game> uninstalled"); none during play, where banners are not shown.
  model.notify={_,_,text->if(!player.active&&!joiner.active)Toast.makeText(this,tr(text),Toast.LENGTH_SHORT).show()}
  app.tilePx=tilePx
  lifecycleScope.launch{androidx.compose.runtime.snapshotFlow{app.tilePx}.drop(1).collect{prefs.edit().putInt(TILE_PX,it).apply()}}
  if(BuildConfig.UPDATES)app.updates=ClientUpdates(this,lifecycleScope,model,settings,
   ReleaseSource("phone",BuildConfig.UPDATE_TEST).takeIf{!BuildConfig.DEBUG||BuildConfig.UPDATE_TEST.isNotEmpty()},app::tellUpdate){player.active||joiner.active}
  player.ended=::ended
  joiner.ended=::joinEnded
  // The screen stays on while the phone's own screen is the controller; a joined physical pad lets it sleep.
  joiner.picked={keepScreenOn(it is ControllerChoice.Active.Virtual)}
  val always=applicationContext;ClosesUnderway.changed={PlayService.hold(always,it)}
  PlayService.owner=object:PlayService.Owner{
   override fun closeGame(){if(app.player.active)app.player.closeGame()}
   override fun leave(){if(app.player.active){app.player.session.background();app.player.leave()}}
   override fun leaveJoin(){app.joiner.leave()}
  }
  inputManager=getSystemService(InputManager::class.java)
  inputManager.registerInputDeviceListener(this,null)
  // Asked when Microphone is switched on, in Settings or the overlay; never at Play.
  lifecycleScope.launch{androidx.compose.runtime.snapshotFlow{settings.microphone}.drop(1).collect{on->if(on)askMicrophone()}}
  setContent{LanguageRoot(settings.language){PhoneRoot(app)}}
  // After the first frame, the decoder query (MediaCodecList) runs on a worker, not on the main thread when Settings, the game panel or the overlay first needs it.
  window.decorView.post{model.submit{val t=SystemClock.uptimeMillis();PlayingDisplayProbe.support(this,phone=true);StartLog.once("decoders","ms=${SystemClock.uptimeMillis()-t}")}}
  if(savedInstanceState==null)openLink(intent)
  Shortcuts.sign(this)
  askNotificationsOnce()
 }

 /** The running-game notification (Return, Close) needs it: asked once, when the app first opens, never over a starting stream. */
 private fun askNotificationsOnce(){
  if(Build.VERSION.SDK_INT<33||checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)==PackageManager.PERMISSION_GRANTED)return
  val asks=getSharedPreferences("phone_asks",MODE_PRIVATE)
  if(asks.getBoolean("notifications",false))return
  asks.edit().putBoolean("notifications",true).apply()
  requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS),NOTIFICATIONS)
 }

 private fun askMicrophone(){
  if(checkSelfPermission(android.Manifest.permission.RECORD_AUDIO)!=android.content.pm.PackageManager.PERMISSION_GRANTED)requestPermissions(arrayOf(android.Manifest.permission.RECORD_AUDIO),21)
 }

 /** A launcher shortcut or an `mygs://play` link: the game page, then Play; pairing and the host's admission still decide. */
 override fun onNewIntent(intent:android.content.Intent){super.onNewIntent(intent);setIntent(intent);openLink(intent)}
 private var linkLookup:Job?=null
 private fun openLink(intent:android.content.Intent?){
  // Only the app's own shortcuts: another app's link lacks this install's key.
  val link=LinkKey.of(this).open(intent?.dataString,intent?.getStringExtra(LinkKey.EXTRA))?:return
  if(app.player.active||app.joiner.active)return
  linkLookup?.cancel()
  linkLookup=lifecycleScope.launch{
   when(val target=app.model.await(link)){
    // The lookup can take seconds: a stream started meanwhile wins.
    is LinkTarget.Play->if(!app.player.active&&!app.joiner.active&&streamLookup?.isActive!=true){app.go(Route.Library);app.go(Route.Game(target.title.key));app.play(target.title,target.game)}
    is LinkTarget.Problem->{app.cue(Cue.ERROR);Toast.makeText(this@PhoneActivity,tr(target.message),Toast.LENGTH_LONG).show()}
    LinkTarget.Wait->Unit
   }
  }
 }

 /** Play or Resume: the stream starts at the screen's own size and rate (90 fps where it has it), with this game's controller. */
 private var streamLookup:Job?=null
 private fun play(title:Title,game:Game,launchAction:String?,forced:org.json.JSONObject?=null){
  // A controller-only join and a stream cannot run together on this phone.
  if(app.joiner.active)return app.cue(Cue.ERROR)
  // A Play pressed by hand drops a link still being looked up.
  linkLookup?.cancel()
  val host=app.model.host(game.hostId)?:return
  if(streamLookup?.isActive==true)return
  streamLookup=lifecycleScope.launch{
   val s=app.settings
   // Before the host starts the game: it would still apply the values it kept for this phone. This game's own values are read from its host, or kept as cached.
   withContext(Dispatchers.IO){DeviceStream.forget(host,s);app.hostValues.refresh(title,game)}
   // The overlay's rows are this game's values, the on-screen controller and vibration Settings'.
   val g=app.games.forGame(title,game)
   if(!lifecycle.currentState.isAtLeast(androidx.lifecycle.Lifecycle.State.STARTED))return@launch
   // A stream test run ([PhoneMatrix]) brings its own picture.
   val display=forced?:PlayingDisplayProbe.playingDisplay(this@PhoneActivity,g,phone=true)?:return@launch app.cue(Cue.ERROR)
   if(app.updates?.beforePlay()==false)return@launch app.cue(Cue.ERROR)
   app.playSettings=g
   app.player.haptics(HapticSettings(mode=s.haptics),ClientSettings.hapticGain(s.strength))
   padSettings(app.player.input,g)
   app.player.microphoneAllowed={app.playSettings.microphone&&checkSelfPermission(Manifest.permission.RECORD_AUDIO)==PackageManager.PERMISSION_GRANTED}
   val choice=ControllerChoice(s.onScreen,defaultController(app,title,game.source))
   app.player.session.begin(choice)
   localPads().forEach{p->InputDevice.getDevice(p.deviceId)?.let(app.player::padAdded)}
   // Restart game launches as this Play does, with the game's values saved by then.
   app.player.relaunch={app.playSettings.let{now->PlayingDisplayProbe.playingDisplay(this@PhoneActivity,now,phone=true)?.let{
    StreamPlayer.Relaunch(it,StreamSetup.launchOptions(restartAction(launchAction)),LatencyProfile.parse(now.latency))}}}
   // A game another device plays continues here with this phone's own values, not this game's.
   app.player.handOver={fps->PlayingDisplayProbe.playingDisplay(this@PhoneActivity,s,phone=true,fps=fps)?.let{
    app.playSettings=s;StreamPlayer.Relaunch(it,StreamSetup.launchOptions(launchAction),LatencyProfile.parse(s.latency))}}
   // A test run has no restart: its picture is the run's own, not Settings'.
   if(forced!=null)app.player.relaunch=null
   app.player.start(host,title,game,display,StreamSetup.launchOptions(launchAction),LatencyProfile.parse(g.latency),matrixDiagnostics=forced!=null)
   // A start that failed at once stays on the game page, where its words show ([ended] brings it there from the Library).
   if(!app.player.active)return@launch
   // Game mode is always on.
   gameModeActive=true
   groupBackground()
   app.model.pause()
   app.art.pause(title.copies.firstOrNull{it.hasLogo}?:game)
   GameMode.enter(this@PhoneActivity)
   app.go(Route.Playing)
   wifiLock?.close();wifiLock=StreamWifiLock(this@PhoneActivity)
   keepScreenOn(true)
   audioFocus()
   // Without notifications the stream plays and leaving disconnects; the ask was at the app's first open.
   PlayService.start(this@PhoneActivity,title.name,host.name)
  }
 }
 /** Join the game running on [hostId] with [pick]; the service keeps the join through Home and the lock screen. */
 private fun join(hostId:String,pick:JoinPick){
  val host=app.model.host(hostId)?:return
  val roster=app.rosters[hostId]?.takeIf{it.joinable}?:return app.cue(Cue.ERROR)
  val s=app.settings
  val fallback=mygsFallback(app,pick.active)?:return app.cue(Cue.ERROR)
  if(app.updates?.beforePlay()==false)return app.cue(Cue.ERROR)
  padSettings(app.joiner.capture,s)
  // Also not while a Play still looks up the game's values: it would start the stream beside the join.
  if(app.player.active||streamLookup?.isActive==true||!app.joiner.start(host,roster,pick.active,fallback,HapticSettings(mode=s.haptics),ClientSettings.hapticGain(s.strength)))return app.cue(Cue.ERROR)
  PlayService.start(this,roster.game?:"a game",host.name,join=true)
  wifiLock?.close();wifiLock=StreamWifiLock(this)
 }
 /** While a stream plays or the phone is a joined on-screen controller: never on Library, Settings and the rest. */
 private fun keepScreenOn(on:Boolean)=if(on)window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
 /** The join ended: the service stops; a quiet end goes back to Devices, a failure stays on the pick with its words. */
 private fun joinEnded(){
  PlayService.stop(this)
  wifiLock?.close();wifiLock=null
  keepScreenOn(false)
  if(app.joiner.message==null)app.nav.leftJoin()
 }
 @Deprecated("ComponentActivity still delivers it")
 override fun onRequestPermissionsResult(code:Int,permissions:Array<String>,results:IntArray){
  super.onRequestPermissionsResult(code,permissions,results)
  if(Manifest.permission.RECORD_AUDIO in permissions)app.player.syncMicrophone()
  val phase=app.player.phase
  if(code==NOTIFICATIONS&&app.joiner.active&&!PlayService.running){
   app.joiner.roster?.let{r->PlayService.start(this,r.game?:"a game",app.joiner.host?.name?:"",join=true)};return
  }
  if(code==NOTIFICATIONS&&app.player.active&&!PlayService.running){
   val (title,game)=when(phase){is Phase.Starting->phase.title to phase.game;is Phase.Asking->phase.title to phase.game;is Phase.Playing->phase.title to phase.game;else->return}
   PlayService.start(this,title.name,app.model.host(game.hostId)?.name?:"")
  }
 }
 /** The stream stopped (left, ended or closed), also while MyGS is away: everything it held is let go. */
 private fun ended(){
  PlayService.stop(this)
  wifiLock?.close();wifiLock=null
  keepScreenOn(false)
  focusRequest?.let{getSystemService(AudioManager::class.java).abandonAudioFocusRequest(it)};focusRequest=null
  leaveGameMode()
  (app.player.phase as? Phase.Ended)?.let{
   restoreArt(it.game)
   Shortcuts.played(this,HomeEntry(it.title.name,LaunchLink.of(it.game),0))
   app.nav.leftPlay(it.title.key)
   // The host asks which tool to use instead: its question opens over the game's page.
   if(it.code=="runtime-required")app.asks.askAbout(it.game.hostId,it.game.id)
  }
 }
 /** After a game, the kept art of the screen it returns to is decoded before that screen is composed: the backdrop, the logo and the Library's page at its place. */
 private fun restoreArt(game:Game){
  app.art.preload(listOf(game),ArtKind.BACKGROUND,BACKDROP_PX,app.post)
  app.art.preload(listOf(game),ArtKind.COVER,PAGE_COVER_PX,app.post)
  if(game.hasLogo)app.art.preload(listOf(game),ArtKind.TITLE,ArtKind.TITLE_WIDTH,app.post)
  val first=if(app.libraryUpright==true)app.libraryGrid.firstVisibleItemIndex else app.libraryRow.firstVisibleItemIndex
  if(app.tilePx>0)app.art.preload(libraryPage(app.model,first),ArtKind.COVER,app.tilePx,app.post)
 }
 private fun leaveGameMode(){
  if(!gameModeActive)return
  gameModeActive=false
  GameMode.leave(this)
  if(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)){
   app.model.resume()
   groupForeground()
  }
 }
 /** Game audio; losing focus (a call, another app's sound) mutes the stream and closes the input gate until it returns. */
 private fun audioFocus(){
  val session=app.player.session
  val request=AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
   .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
   // Asked during a call: the gain arrives when the call ends instead of a refusal that nothing follows.
   .setAcceptsDelayedFocusGain(true)
   .setOnAudioFocusChangeListener({change->
    when(change){
     AudioManager.AUDIOFOCUS_GAIN->session.audio=true
     AudioManager.AUDIOFOCUS_LOSS->{session.audio=false;focusGone=true}
     AudioManager.AUDIOFOCUS_LOSS_TRANSIENT->session.audio=false
    }
   },Handler(mainLooper)).build()
  focusRequest?.let{getSystemService(AudioManager::class.java).abandonAudioFocusRequest(it)}
  focusRequest=request;focusGone=false
  session.audio=getSystemService(AudioManager::class.java).requestAudioFocus(request)==AudioManager.AUDIOFOCUS_REQUEST_GRANTED
 }
 private fun installId():String=prefs.getString("install_id",null)?:java.util.UUID.randomUUID().toString().also{prefs.edit().putString("install_id",it).apply()}

 private var network:NetworkWatch?=null
 // The stream test hook exists only in builds with test hooks.
 private var matrix:PhoneMatrix?=null
 private var groupAsk:GroupAskHook?=null
 override fun onStart(){
  super.onStart()
  if(BuildConfig.TEST_HOOKS)matrix=PhoneMatrix(this,app){t,g,d->play(t,g,null,d)}.also{it.register()}
  if(BuildConfig.TEST_HOOKS)groupAsk=GroupAskHook(this,app.group,"app.mygs.phone.GROUP_ASK").also{it.register()}
  if(!gameModeActive)groupForeground()
  // A permanent loss is never followed by a gain: ask again on return.
  if(app.player.active)audioFocus()
  app.player.session.foreground();app.joiner.foreground();app.sounds.open()
  // Back in front: a host may have restarted while the phone slept, so its connections and what it said are fetched again.
  if(!gameModeActive)app.model.wake()
  network=NetworkWatch(this){app.model.networkChanged()}
 }
 override fun onResume(){super.onResume();app.updates?.resume()}
 override fun onPause(){app.updates?.pause();super.onPause()}
 override fun onStop(){
  matrix?.unregister();matrix=null
  groupAsk?.unregister();groupAsk=null
  groupBackground()
  app.asks.dropPlay()
  val player=app.player
  // Neutral first, then the gate closes and the sound mutes; the stream stays while the service keeps MyGS running.
  player.session.background()
  if(player.active){
   val awake=getSystemService(PowerManager::class.java).isInteractive&&!getSystemService(KeyguardManager::class.java).isKeyguardLocked
   if(!awake)player.leave()
   else if(!PlayService.allowed(this)){
    // Without notifications nothing keeps MyGS running: leaving disconnects, said once.
    val said=prefs.getBoolean("said_leaving_disconnects",false)
    prefs.edit().putBoolean("said_leaving_disconnects",true).apply()
    player.leave(if(said)null else "Stream stopped. Turn on notifications to keep it.")
   }
   else if(!PlayService.running&&!PlayService.starting)player.leave("MyGS could not keep the stream while away")
  }
  // A join stays through Home and the lock screen while the service runs; neutral first either way.
  val joiner=app.joiner
  joiner.background()
  if(joiner.active){
   if(!PlayService.allowed(this)){
    val said=prefs.getBoolean("said_leaving_leaves_join",false)
    prefs.edit().putBoolean("said_leaving_leaves_join",true).apply()
    joiner.leave(if(said)null else "Notifications are off, so leaving MyGS left the game")
   }
   else if(!PlayService.running&&!PlayService.starting)joiner.leave("MyGS could not keep the controller while away")
  }
  network?.close();network=null
  app.model.pause();app.sounds.release()
  super.onStop()
 }
 /** Home during a game with Picture in picture on: the stream keeps playing in a small window, input blocked ([PlaySession.pip]). */
 override fun onUserLeaveHint(){
  super.onUserLeaveHint()
  if(!app.settings.pictureInPicture||app.nav.top!=Route.Playing||app.player.phase !is Phase.Playing)return
  val v=window.decorView
  // Android takes ratios from 1:2.39 to 2.39:1 only.
  val ratio=(v.width.toFloat()/maxOf(1,v.height)).coerceIn(0.42f,2.39f)
  runCatching{enterPictureInPictureMode(android.app.PictureInPictureParams.Builder().setAspectRatio(android.util.Rational((ratio*1000).toInt(),1000)).build())}
 }
 override fun onPictureInPictureModeChanged(inPip:Boolean,config:android.content.res.Configuration){
  super.onPictureInPictureModeChanged(inPip,config)
  app.player.session.pip(inPip)
 }
 override fun onWindowFocusChanged(hasFocus:Boolean){
  super.onWindowFocusChanged(hasFocus);app.player.session.focused=hasFocus;app.joiner.focus(hasFocus)
  // Back from the shade after another app took the sound for good (a transient loss gets its gain by itself).
  if(hasFocus&&app.player.active&&focusGone)audioFocus()
 }
 /** Controller events as they arrive, not once per frame. */
 override fun onAttachedToWindow(){super.onAttachedToWindow();InputCapture.unbuffered(window.decorView)}
 override fun onDestroy(){
  app.updates?.close()
  inputManager.unregisterInputDeviceListener(this)
  PlayService.owner=null;PlayService.stop(this)
  wifiLock?.close();wifiLock=null
  leaveGameMode()
  app.joiner.leave();app.player.close();app.model.close();app.art.close();super.onDestroy()
 }
 override fun onTrimMemory(level:Int){super.onTrimMemory(level);app.art.onTrimMemory(level)}

 override fun dispatchKeyEvent(e:KeyEvent):Boolean {
  // A controller under test is read whole; the rest of a hold that left the page is swallowed.
  if(app.nav.top is Route.PadTest&&app.padMonitor.key(e))return true
  if(app.padMonitor.swallow(e))return true
  // Only on the play screen: a screen opened from the panel (the layout editor) gets the controller itself.
  if(app.nav.top==Route.Playing&&app.player.key(e))return true
  if(app.nav.top is Route.Join&&app.joiner.key(e))return true
  // The screens read the key by the controller's own layout (MenuKeys); the game and the test above read it raw.
  val t=MenuKeys.of(e)
  val k=t?:e
  if(e.action==KeyEvent.ACTION_DOWN)app.padFamily=if(e.isFromSource(InputDevice.SOURCE_GAMEPAD)||e.isFromSource(InputDevice.SOURCE_JOYSTICK))localPadFamily(e.deviceId) else null
  if(triggers.key(k.deviceId,k.keyCode){app.player.input.menuAnalogTriggers(e)})return true
  // Nothing focused (touch mode): the first direction or A focuses the screen's entry item and does nothing else.
  if(entersFirst(k.keyCode,k.action==KeyEvent.ACTION_DOWN,k.repeatCount,app.focusInside)&&app.enter())return true
  if(entersThenActs(k.keyCode,k.action==KeyEvent.ACTION_DOWN,k.repeatCount,app.focusInside))app.enter()
  if(t==null)return super.dispatchKeyEvent(e)
  MenuKeys.send(t){super.dispatchKeyEvent(it)}
  return true
 }
 private val statsTap by lazy { StatsTap(android.view.ViewConfiguration.get(this).scaledTouchSlop) }
 override fun dispatchTouchEvent(e:MotionEvent):Boolean {
  if(app.nav.top==Route.Playing&&app.player.phase is Phase.Playing){
   when(statsTap.touch(e)){
    StatsTap.Result.CLAIM->{
     val cancel=MotionEvent.obtain(e)
     try{cancel.action=MotionEvent.ACTION_CANCEL;super.dispatchTouchEvent(cancel)}finally{cancel.recycle()}
     return true
    }
    StatsTap.Result.CONSUME->return true
    StatsTap.Result.TOGGLE->{app.playSettings.changeStatsOverlay(!app.playSettings.statsOverlay);return true}
    StatsTap.Result.PASS->Unit
   }
  }
  return super.dispatchTouchEvent(e)
 }
 override fun dispatchGenericMotionEvent(e:MotionEvent):Boolean {
  if(app.nav.top is Route.PadTest&&app.padMonitor.motion(e))return true
  // Outside a game the triggers reach the screens as LT and RT keys, as on the TV (tv TvActivity). They are read
  // during the game too, so a trigger still held when the panel opens or the game ends is not a new press.
  val keys=if(e.isFromSource(InputDevice.SOURCE_JOYSTICK)&&e.action==MotionEvent.ACTION_MOVE){
   // The pad's own trigger axes (a DualSense on the generic layout has them on RX and RY), or the usual ones.
   val own=app.player.input.menuTriggers(e)
   triggers.motion(e.deviceId,maxOf(own?.get(0)?:0f,e.getAxisValue(MotionEvent.AXIS_LTRIGGER),e.getAxisValue(MotionEvent.AXIS_BRAKE)),maxOf(own?.get(1)?:0f,e.getAxisValue(MotionEvent.AXIS_RTRIGGER),e.getAxisValue(MotionEvent.AXIS_GAS)))
  }else emptyList()
  if(app.nav.top==Route.Playing&&app.player.motion(e))return true
  if(app.nav.top is Route.Join&&app.joiner.motion(e))return true
  for((code,down) in keys){
   if(entersThenActs(code,down,0,app.focusInside))app.enter()
   super.dispatchKeyEvent(KeyEvent(e.eventTime,e.eventTime,if(down)KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP,code,0,0,e.deviceId,0,0,InputDevice.SOURCE_GAMEPAD))
  }
  return super.dispatchGenericMotionEvent(e)
 }
 private val triggers=TriggerKeys()
 override fun onInputDeviceAdded(id:Int){app.player.input.deviceAdded();InputDevice.getDevice(id)?.let{app.player.padAdded(it);app.joiner.padAdded(it)}}
 override fun onInputDeviceChanged(id:Int){InputDevice.getDevice(id)?.let{app.player.padAdded(it);app.joiner.padAdded(it)}}
 override fun onInputDeviceRemoved(id:Int){app.player.padGone(id);app.joiner.padGone(id)}

 /** The group listens and announces while this phone is in front and plays nothing, under a multicast lock. */
 private var groupLock:android.net.wifi.WifiManager.MulticastLock?=null
 private fun groupForeground(){
  if(groupLock==null)groupLock=runCatching{applicationContext.getSystemService(android.net.wifi.WifiManager::class.java)
   ?.createMulticastLock("mygs-phone-group")?.apply{setReferenceCounted(false);acquire()}}.getOrNull()
  app.group.onForeground()
 }
 private fun groupBackground(){
  app.group.onBackground()
  runCatching{groupLock?.takeIf{it.isHeld}?.release()};groupLock=null
 }
 private fun withMulticast(block:()->Unit){
  val wifi=applicationContext.getSystemService(android.net.wifi.WifiManager::class.java)
  val lock=runCatching{wifi?.createMulticastLock("mygs-phone")?.apply{setReferenceCounted(false);acquire()}}.getOrNull()
  try{block()}finally{runCatching{if(lock?.isHeld==true)lock.release()}}
 }
 private companion object { const val NOTIFICATIONS=20;const val TILE_PX="tile_px";const val SEEN_ASKS="seen_asks" }
}
