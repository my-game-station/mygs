package app.mygs.receiver.tv

import app.mygs.ui.tr
import android.content.pm.ActivityInfo
import android.hardware.input.InputManager
import android.view.InputDevice
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Handler
import android.os.Bundle
import android.os.SystemClock
import android.os.Trace
import android.os.Vibrator
import android.provider.Settings
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.WindowManager
import android.widget.Toast
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import app.mygs.core.start.StartLog
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.filterNotNull
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import app.mygs.receiver.AndroidHaptics
import app.mygs.receiver.HapticRouter
import app.mygs.core.group.GroupController
import app.mygs.core.group.NativeGroup
import app.mygs.core.group.cleanDeviceName
import app.mygs.core.group.hosts
import app.mygs.core.hosts.*
import app.mygs.core.launch.await
import app.mygs.core.library.*
import app.mygs.core.pads.*
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.ui.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.util.concurrent.FutureTask
import kotlin.coroutines.EmptyCoroutineContext
import app.mygs.core.group.GroupAskHook
import app.mygs.receiver.StreamWifiLock
import app.mygs.receiver.usb.XboxUsbDriver
import app.mygs.receiver.BuildConfig
import app.mygs.ui.LanguageRoot
import app.mygs.receiver.R
import app.mygs.core.art.ArtKind
import app.mygs.core.updates.ClientUpdates
import app.mygs.ui.R as MygsR
import app.mygs.core.updates.ReleaseSource
import app.mygs.core.launch.LinkKey
import app.mygs.core.launch.LinkTarget
import app.mygs.receiver.LatencyProfile
import app.mygs.core.launch.homeEntries
import app.mygs.core.launch.LaunchLink
import app.mygs.receiver.NetworkWatch
import app.mygs.receiver.TvStatsKey

/**
 * The TV app: library, play, devices, pairing, controllers and settings, for the remote and
 * the controller. One activity; while a game plays the launcher is not composed, art is freed,
 * the cue player is released and nothing polls the hosts.
 */
class TvActivity:ComponentActivity(),InputManager.InputDeviceListener {
 private lateinit var app:TvApp
 private var inputManager:InputManager?=null
 private var servicesStarted=false
 private var skipSplash by mutableStateOf(false)
 private val startKeys=HeldStartKeys<()->Unit>(false)
 private val contentShown=CompletableDeferred<Unit>()
 private val servicesReady=CompletableDeferred<Unit>()
 private var matrix:StreamMatrix?=null
 private var groupAsk:GroupAskHook?=null
 private var playing=false
 private var gameModeActive=false
 private var wifiLock:StreamWifiLock?=null
 private var xboxUsb:XboxUsbDriver?=null

 override fun onCreate(state:Bundle?){
  StartLog.once("create")
  // Settings decide the initial layout and motion, so read them while the window is set up.
  val readSettings=FutureTask{startTrace("MygsStart.settings"){ClientSettings(applicationContext,tv=true)}}
  Dispatchers.IO.dispatch(EmptyCoroutineContext,readSettings)
  super.onCreate(state)
  val cold=!createdActivity&&state==null
  createdActivity=true
  val launcher=BuildConfig.LAUNCHER
  volumeControlStream=AudioManager.STREAM_MUSIC
  // MyGS Launcher holds the screen on only while a game plays.
  if(!launcher)window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
  WindowCompat.setDecorFitsSystemWindows(window,false)
  WindowInsetsControllerCompat(window,window.decorView).apply{hide(WindowInsetsCompat.Type.systemBars());systemBarsBehavior=WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE}
  val settings=startTrace("MygsStart.settings-ready"){readSettings.get()}
  val sounds=Sounds(this).apply{enabled=settings.sounds;volume=settings.volume/100f}
  val ui=TvUi(sounds,settings){block->runOnUiThread(block)}
  val name=cleanDeviceName(getSharedPreferences("group",MODE_PRIVATE).getString("name",null)
   ?:Settings.Global.getString(contentResolver,Settings.Global.DEVICE_NAME)?:android.os.Build.MODEL).let{if(it=="Phone")"TV" else it}
  val group=GroupController(NativeGroup,filesDir.absolutePath,name,"tv",mainExecutor,
   saveName={getSharedPreferences("group",MODE_PRIVATE).edit().putString("name",it).apply()})
  val model=LibraryModel({group.current()?.hosts().orEmpty()},::withMulticast,ui.post,LibrarySnapshot(java.io.File(filesDir,"library.json")),
   deferKept=true,deferHosts=true,mergeScope=lifecycleScope,pollUi={block->
    // Cache-first rows keep their contents while the live requests are already in flight.
    if(!launcher)ui.post(block)
    else lifecycleScope.launch{servicesReady.await();block()}
   },clientSettings=settings)
  // A finished uninstall is told once under the bell.
  model.notify={hostId,key,text->TvNotices.post("tv:$key",model.host(hostId)?.name.orEmpty(),text)}
  val makeArt={ArtCache(this,model,ArtCache.TV_MEMORY_BYTES,if(launcher)ArtCache.LAUNCHER_WIDE_BYTES else ArtCache.WIDE_BYTES)}
  val makePlayer={startTrace("MygsStart.player"){
   val haptics=HapticRouter(AndroidHaptics(getSystemService(Vibrator::class.java))){SystemClock.elapsedRealtime()}
   TvPlayer(haptics,{matrix?.display?:StreamSetup.attach(app.playSettings)},{app.playSettings.takeIf{matrix?.display==null}})
    .also{it.windowFocus(hasWindowFocus())}
  }}
  val games={GameStreamSettings(getSharedPreferences("game_settings",MODE_PRIVATE),getSharedPreferences("tv_settings",MODE_PRIVATE),tv=true)}
  @Suppress("DEPRECATION")
  val hostValues={values:GameStreamSettings->HostGameValues(values,{h,m,p,b->model.feature(h,m,p,b)},model::submit,{ClientSettings.displayRate(windowManager.defaultDisplay.refreshRate,null)},ui.post)}
  val lists=if(launcher)HomeLists(this) else null
  val reveal=if(launcher)LauncherReveal(cold) else null
  startKeys.holding=reveal?.cold==true
  // The library follows the group's hosts.
  group.onStatus={if(!model.frozen)model.reload()}
  group.start()
  val asked=getSharedPreferences("asks",MODE_PRIVATE)
  app=TvApp(ui,TvNav(),model,makeArt,makePlayer,group,
   startGame=::play,exit={finish()},localPads={localPads().map{PadRef.Local(it.deviceId,it.name)}},
   padMonitor=LocalPadMonitor(),
   homeLists=lists,launcherReveal=reveal,startOn=if(launcher)settings.launcher.startOn else "apps",makeGames=games,makeHostValues=hostValues,
   seenAsks=asked.getString("seen",null)?.split('\n').orEmpty(),keepAsks={asked.edit().putString("seen",it.joinToString("\n")).apply()})
  app.askMicrophone=::askMicrophone
  MenuKeys.bit={app.player.input.menuBit(it)}
  if(lists!=null)lifecycleScope.launch{lists.loadApps{contentShown.await()}}
  if(reveal!=null)lifecycleScope.launch{
   reveal.gradient=withContext(Dispatchers.IO){HomeGradient.get(this@TvActivity)}
  }
  var firstDraw=true
  val frame=Modifier.drawWithContent{
   drawContent()
   if(firstDraw){
    firstDraw=false
    StartLog.once("splash")
    StartLog.once("first-frame")
    window.decorView.post{if(!isDestroyed)startAfterFrame()}
   }
  }
  val since=SystemClock.uptimeMillis()
  val reduced=settings.reducedMotion||!android.animation.ValueAnimator.areAnimatorsEnabled()
  val overlay=if(launcher&&cold)LauncherStartOverlay(this,reduced) else null
  setContent{
   TvStartup(!launcher&&cold&&!skipSplash,since,{if(lists!=null)lists.apps!=null else app.snapshotReady},
    settings.reducedMotion||!android.animation.ValueAnimator.areAnimatorsEnabled(),frame,shown={if(overlay==null)contentShown.complete(Unit)}){
    val player=app.existingPlayer()
    if(player!=null){
     val phase=player.phase
     LaunchedEffect(phase::class,(phase as? Phase.Playing)?.let{player.facts?.hdr}){onPhase()}
     LaunchedEffect(player.menu){if(!player.menu)regainAudio()}
     if(launcher)LaunchedEffect(player.active){
      if(player.active)window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
     }
    }
    LanguageRoot(settings.language){TvRoot(app)}
   }
  }
  if(launcher)window.setBackgroundDrawableResource(MygsR.color.start_ground)
  if(overlay!=null){
   addContentView(overlay,android.view.ViewGroup.LayoutParams(-1,-1))
   lifecycleScope.launch{
    val start=checkNotNull(reveal)
    snapshotFlow{start.ready(lists?.apps!=null,lists?.inputs!=null,settings.launcher.showInputs)}.first{it}
    StartLog.once("ready")
    StartLog.once("reveal-start")
    val logoGone=CompletableDeferred<Unit>()
    overlay.fadeOut(reduced){logoGone.complete(Unit)}
    logoGone.await()
    start.showHome(reduced)
    app.homePresented=true
    StartLog.once("reveal-end")
    startKeys.release{it()}
    contentShown.complete(Unit)
    start.banners=emptyMap()
   }
  }
  if(lists!=null&&reveal!=null){
   lifecycleScope.launch{stageRows(lists,reveal,reduced)}
   if(reveal.cold)lifecycleScope.launch{settleLauncher(lists,reveal,reduced)}
  }
  if(state==null)openLink(intent)
 }

 private suspend fun settleLauncher(lists:HomeLists,start:LauncherReveal,reduced:Boolean){
  servicesReady.await()
  awaitQuietStart(snapshotFlow{
   val views=app.model.views
   val noGamesYet=!app.gamesKnown()&&views.none{it.status==HostStatus.CHECKING}
   start.rowsIn(noGamesYet) to listOf(lists.apps,lists.inputs,app.model.titles,
    views.map{it.status},start.artRevision,app.support)
  },rowsIn={it.first})
  start.showEffects(reduced)
 }

 private suspend fun stageRows(lists:HomeLists,start:LauncherReveal,reduced:Boolean){
  val showAtStart=app.ui.settings.launcher.showInputs
  if(showAtStart)lists.readKeptInputs()
  // An empty kept scan is enough to reveal; the resumed watcher picks up the current inputs afterward.
  if(needsStartupInputScan(showAtStart,lists.inputs))lists.refreshInputs()
  contentShown.await()
  val showInputs=app.ui.settings.launcher.showInputs&&visibleInputs(lists.inputs.orEmpty(),app.ui.settings.launcher.hiddenInputs).isNotEmpty()
  start.inputsShown=true
  lifecycleScope.launch{repeatOnLifecycle(Lifecycle.State.RESUMED){lists.watchInputs()}}
  if(showInputs)start.inputs.revealTo(Motion.startReveal(reduced)) else start.inputs.snapTo(1f)
  snapshotFlow{app.snapshotReady}.first{it}
  if(app.gamesKnown()||gamesSettled(false,false,app.model.views.map{it.status}))showGames(start,reduced)
  start.keptRowsShown.complete(Unit)
  if(!start.gamesShown){
   snapshotFlow{gamesSettled(app.gamesKnown(),app.shelfReady(),app.model.views.map{it.status})}.first{it}
   showGames(start,reduced)
  }
 }

 private suspend fun showGames(start:LauncherReveal,reduced:Boolean){
  start.gamesShown=true
  start.games.revealTo(Motion.startReveal(reduced))
 }

 private fun startAfterFrame(){
  val model=app.model
  val settings=app.ui.settings
  val start=app.launcherReveal
  val hostsReady=CompletableDeferred<Unit>()
  lifecycleScope.launch{
   model.restoreKept()
   // Sample hosts, games and questions, only in builds with test hooks.
   if(BuildConfig.TEST_HOOKS&&intent.getBooleanExtra("mygs_tv_preview",false))runCatching{Class.forName("app.mygs.receiver.tv.TvPreview").getMethod("fill",TvApp::class.java,String::class.java).invoke(null,app,intent.getStringExtra("scene"))}
   StartLog.once("model","titles=${model.titles.size}")
   hostsReady.complete(Unit)
   lifecycleScope.launch{app.watchShelf()}
   val shelf=snapshotFlow{app.libraryShelf}.filterNotNull().first()
   if(start==null){
    val first=firstLibraryCovers(shelf.tiles,settings.libraryLayout=="shelf")
    app.art.preload(first,ArtKind.COVER,coverPx(androidx.compose.ui.unit.Density(this@TvActivity)),app.ui.post)
   }
   app.snapshotReady=true
  }
  if(start!=null)lifecycleScope.launch{
   snapshotFlow{app.homePresented}.first{it}
   hostsReady.await()
   if(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))resumeLibrary()
   start.keptRowsShown.await()
   startServices()
  }else lifecycleScope.launch{
   startServices()
   snapshotFlow{app.snapshotReady}.first{it}
   if(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))resumeLibrary()
  }
  // Construct the player after the first draw, before input services need it.
  app.player
 }

 private fun startServices(){
  val model=app.model
  val settings=app.ui.settings
  if(BuildConfig.LAUNCHER)Standby.giveBackUnused(this,settings.launcher.turnOffAfter)
  lifecycleScope.launch{
   app.support=withContext(Dispatchers.IO){
    val t=SystemClock.uptimeMillis()
    runCatching{PlayingDisplayProbe.support(this@TvActivity)}.getOrNull().also{StartLog.once("decoders","ms=${SystemClock.uptimeMillis()-t}")}
   }
  }
  if(BuildConfig.UPDATES)app.updates=ClientUpdates(this,lifecycleScope,model,settings,
   ReleaseSource(if(BuildConfig.LAUNCHER)"tv-launcher" else "tv",BuildConfig.UPDATE_TEST).takeIf{!BuildConfig.DEBUG||BuildConfig.UPDATE_TEST.isNotEmpty()},TvNotices::update){app.existingPlayer()?.active==true}
  // The stream test hook exists only in builds with test hooks.
  matrix=if(BuildConfig.TEST_HOOKS)StreamMatrix(this,app) else null
  inputManager=getSystemService(InputManager::class.java).also{it.registerInputDeviceListener(this,null)}
  // Play and the input listener share the same player. USB discovery starts only after the first draw.
  val player=app.player
  xboxUsb=XboxUsbDriver(this,player.input,{settings.xboxUsbDriver=="auto"},player::driverPadOpened,player::driverPadGone)
  servicesStarted=true
  if(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))startVisibleServices()
  if(lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED))app.updates?.resume()
  servicesReady.complete(Unit)
  // Asked when Microphone is switched on, in Settings or the overlay; never at Play.
  lifecycleScope.launch{snapshotFlow{settings.microphone}.drop(1).collect{on->if(on)askMicrophone()}}
  // Home entries from before links carried the key: the first tap on each still opens nothing.
  lifecycleScope.launch(Dispatchers.IO){HomeChannel.sign(this@TvActivity)}
 }

 private fun askMicrophone(){
  if(checkSelfPermission(android.Manifest.permission.RECORD_AUDIO)!=android.content.pm.PackageManager.PERMISSION_GRANTED)requestPermissions(arrayOf(android.Manifest.permission.RECORD_AUDIO),MICROPHONE)
 }

 /** A home-screen program or an `mygs://play` link: the game page, then Play; pairing and the host's admission still decide. */
 override fun onNewIntent(intent:android.content.Intent){super.onNewIntent(intent);if(homePressed(intent))return;setIntent(intent);app.player.relaunched();openLink(intent)}
 /** MyGS Launcher is the home app: the Home button brings Home back on its start row (not during play, where it keeps today's behaviour). */
 private fun homePressed(intent:android.content.Intent):Boolean{
  if(!BuildConfig.LAUNCHER||!intent.hasCategory(android.content.Intent.CATEGORY_HOME)||app.existingPlayer()?.active==true)return false
  if(startKeys.offer{homePressed(intent)})return true
  skipSplash=true
  linkLookup?.cancel()
  cancelShortcutHold();closeOverlays(app.nav);app.asks.leave()
  val row=startRow(app.ui.settings.launcher.startOn)
  app.nav.goHome(if(row==HomeRow.GAMES&&app.nav.focusShelf==null)HomeRow.APPS else row)
  return true
 }
 private var linkLookup:Job?=null
 private fun openLink(intent:android.content.Intent?){
  if(intent?.dataString==null||app.existingPlayer()?.active==true)return
  linkLookup?.cancel()
  linkLookup=lifecycleScope.launch{
   servicesReady.await()
   // Only the app's own home entries: another app's link lacks this install's key.
   val link=LinkKey.of(this@TvActivity).open(intent.dataString,intent.getStringExtra(LinkKey.EXTRA))?:return@launch
   snapshotFlow{app.snapshotReady}.first{it}
   contentShown.await()
   when(val target=app.model.await(link)){
    // The lookup can take seconds: a stream started meanwhile wins.
    is LinkTarget.Play->if(!app.player.active&&streamLookup?.isActive!=true){app.nav.landAfterGame(target.title.key,shelfKeys());app.start(target.title,target.game)}
    is LinkTarget.Problem->{app.ui.cue(Cue.ERROR);Toast.makeText(this@TvActivity,tr(target.message),Toast.LENGTH_LONG).show()}
    LinkTarget.Wait->Unit
   }
  }
 }

 private var streamLookup:Job?=null
 private fun play(title:Title,game:Game,launchAction:String?=null){
  // A Play pressed by hand drops a link still being looked up.
  linkLookup?.cancel()
  val host=app.model.host(game.hostId)?:return
  if(streamLookup?.isActive==true)return
  streamLookup=lifecycleScope.launch{
   servicesReady.await()
   // Before the host starts the game: it would still apply the values it kept for this TV. This game's own values are read from its host, or kept as cached.
   withContext(Dispatchers.IO){DeviceStream.forget(host,app.ui.settings);app.hostValues.refresh(title,game)}
   if(!lifecycle.currentState.isAtLeast(androidx.lifecycle.Lifecycle.State.STARTED))return@launch
   // The overlay reads this game's stream values, with the same fixed input policy as Settings.
   val g=app.games.forGame(title,game)
   val display=PlayingDisplayProbe.playingDisplay(this@TvActivity,g)
   if(display==null){app.ui.cue(Cue.ERROR);return@launch}
   if(app.updates?.beforePlay()==false)return@launch app.ui.cue(Cue.ERROR)
   app.playSettings=g
   app.player.input.swapFaceButtons=g.swapFaceButtons
   app.player.input.swapMouseButtons=g.swapMouseButtons
   app.player.input.reverseScroll=g.reverseScroll
   val microphone=android.Manifest.permission.RECORD_AUDIO
   val granted={checkSelfPermission(microphone)==android.content.pm.PackageManager.PERMISSION_GRANTED}
   app.player.microphoneAllowed={app.playSettings.microphone&&granted()}
   // Restart game launches as this Play does, with the values saved by then.
   app.player.relaunch={app.playSettings.let{now->PlayingDisplayProbe.playingDisplay(this@TvActivity,now)?.let{
    StreamPlayer.Relaunch(it,StreamSetup.launchOptions(restartAction(launchAction)),LatencyProfile.parse(now.latency))}}}
   app.player.start(host,title,game,display,StreamSetup.launchOptions(launchAction),LatencyProfile.parse(g.latency))
  }
 }

 /**
  * After a game, the kept art of the screen it returns to is decoded before that screen is composed: the game page's cover,
  * background and logo, then the Library's page at its place. A cover still drawn without its picture logs an `MygsArt` late line.
  */
 private fun restoreArt(game:Game){
  val post:(()->Unit)->Unit={block->runOnUiThread(block)}
  val density=androidx.compose.ui.unit.Density(this)
  val shelf=app.ui.settings.libraryLayout=="shelf"
  // The Shelf draws no game page cover; its row starts at the played game, in the slot.
  if(app.nav.top is Route.Game)app.art.preload(listOf(game),ArtKind.COVER,with(density){GAME_COVER.roundToPx()},post)
  app.art.preload(listOf(game),ArtKind.BACKGROUND,BACKDROP_PX,post)
  if(game.hasLogo)app.art.preload(listOf(game),ArtKind.TITLE,ArtKind.TITLE_WIDTH,post)
  val page=if(shelf)shelfPage(app.model,app.nav.shelfKey,app.nav.libraryShelf.firstVisibleItemIndex) else libraryPage(app.model,app.nav.libraryGrid.firstVisibleItemIndex)
  app.art.preload(page,ArtKind.COVER,coverPx(density),post)
 }
 /** The covers the Shelf shows now, or null in Grid. */
 private fun shelfKeys()=if(app.ui.settings.libraryLayout=="shelf")libraryShown(app.model).map{it.title.key} else null
 /** Frees what the launcher holds while a game plays, and restores it after. */
 private fun onPhase(){
  val phase=app.player.phase
  val nowPlaying=app.player.active
  if(nowPlaying&&!playing){
   playing=true
   cancelShortcutHold();app.nav.shortcutsOpen=false;app.nav.noticesOpen=false
   // Nothing asks during play.
   app.asks.show()
   // Game mode is always on.
   gameModeActive=true
   groupBackground()
   app.model.pause();app.art.pause((phase as? Phase.Starting)?.let{p->p.title.copies.firstOrNull{it.hasLogo}?:p.game});app.ui.sounds.release()
   Runtime.getRuntime().gc()
   // Ask the TV for its game mode: picture processing (motion smoothing, noise reduction) adds many frames of delay.
   if(android.os.Build.VERSION.SDK_INT>=30)window.setPreferMinimalPostProcessing(true)
   wifiLock=StreamWifiLock(this)
   GameMode.enter(this)
   audioFocus()
  } else if(!nowPlaying&&playing){
   playing=false
   app.playSettings=app.ui.settings
   if(android.os.Build.VERSION.SDK_INT>=30)window.setPreferMinimalPostProcessing(false)
   wifiLock?.close();wifiLock=null
   abandonAudioFocus()
   window.colorMode=ActivityInfo.COLOR_MODE_DEFAULT
   app.ui.sounds.open();app.model.resume();app.asks.show()
   if(gameModeActive){
    gameModeActive=false
    GameMode.leave(this)
    if(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))groupForeground()
   }
   if(phase is Phase.Ended){
    val titles=app.model.titles
    lifecycleScope.launch(Dispatchers.IO){
     val entries=homeEntries(titles,phase.game,System.currentTimeMillis()/1000)
     HomeChannel.refresh(this@TvActivity,entries,entries.firstOrNull{it.link==LaunchLink.of(phase.game)})
    }
    app.nav.landAfterGame(phase.title.key,shelfKeys())
    // The host asks which tool to use instead: its question opens over the game.
    if(phase.code=="runtime-required")app.asks.askAbout(phase.game.hostId,phase.game.id)
    // After the landing: the Shelf's covers are decoded from the selected game's place.
    restoreArt(phase.game)
   }
  }
  if(phase is Phase.Playing)window.colorMode=if(app.player.facts?.hdr==true)ActivityInfo.COLOR_MODE_HDR else ActivityInfo.COLOR_MODE_DEFAULT
 }

 private var focusRequest:AudioFocusRequest?=null
 /** The TV's audio went to another app for good (Android sends no gain after it) or was refused: asked again later. */
 private var audioLost=false
 /** Back in the game (the window has focus again, or the overlay closed) after the audio went elsewhere: ask for it again. */
 private fun regainAudio(){if(playing&&audioLost)audioFocus()}
 /** As the phone: game sound stops while another app holds the TV's audio, and returns with it. */
 private fun audioFocus(){
  val request=AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
   .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
   .setOnAudioFocusChangeListener({change->
    when(change){
     AudioManager.AUDIOFOCUS_GAIN->app.player.setMuted(false)
     AudioManager.AUDIOFOCUS_LOSS->{audioLost=true;app.player.setMuted(true)}
     AudioManager.AUDIOFOCUS_LOSS_TRANSIENT->app.player.setMuted(true)
    }
   },Handler(mainLooper)).build()
  abandonAudioFocus()
  focusRequest=request
  audioLost=getSystemService(AudioManager::class.java).requestAudioFocus(request)!=AudioManager.AUDIOFOCUS_REQUEST_GRANTED
  app.player.setMuted(audioLost)
 }
 private fun abandonAudioFocus(){focusRequest?.let{getSystemService(AudioManager::class.java).abandonAudioFocusRequest(it)};focusRequest=null}

 override fun onWindowFocusChanged(hasFocus:Boolean){super.onWindowFocusChanged(hasFocus);app.existingPlayer()?.windowFocus(hasFocus);if(hasFocus){app.nav.windowFocus++;regainAudio()}else{app.ui.keysLost();cancelShortcutHold();app.nav.questionBack.reset()}}
 private var network:NetworkWatch?=null
 override fun onStart(){
  super.onStart()
  if(servicesStarted)startVisibleServices()
  else if(app.homePresented&&app.snapshotReady)resumeLibrary()
 }
 private fun resumeLibrary(){
  if(!playing){
   StartLog.once("library-poll")
   app.model.resume()
  }
 }
 private fun startVisibleServices(){
  xboxUsb?.start()
  matrix?.register()
  // Test hook: join a group by address, for an emulator the LAN search cannot see.
  if(BuildConfig.TEST_HOOKS)groupAsk=GroupAskHook(this,app.group,"app.mygs.receiver.GROUP_ASK").also{it.register()}
  if(!gameModeActive)groupForeground()
  if(!playing){app.ui.sounds.open();if(app.snapshotReady)resumeLibrary()}
  network=NetworkWatch(this){app.model.networkChanged()}
 }
 override fun onResume(){super.onResume();app.updates?.resume()}
 override fun onPause(){app.updates?.pause();app.ui.keysLost();cancelShortcutHold();super.onPause()}
 override fun onStop(){
  skipSplash=true
  app.nav.startInteracted=true
  network?.close();network=null
  if(servicesStarted)matrix?.unregister()
  groupAsk?.unregister();groupAsk=null
  groupBackground()
  // Home or another app: leave the stream (the host keeps the game for its grace period).
  // onPhase runs from composition, which is paused while stopped: free the Wi-Fi lock and game mode now.
  app.existingPlayer()?.takeIf{it.active}?.leave()
  if(playing)onPhase()
  // A Play that waits for its question must not start on its own later: the question stays in the list and on its game's page.
  app.asks.leave()
  // The app in front gets the wired pad; here it would drive a screen nobody sees.
  xboxUsb?.stop()
  app.model.pause();app.ui.sounds.release()
  // MyGS Launcher, behind another app (Jellyfin, SmartTube): drop its queued art and decoded pictures too (stage 2, speed budget).
  if(BuildConfig.LAUNCHER)app.existingArt()?.pause()
  super.onStop()
 }
 @Deprecated("ComponentActivity still delivers it")
 override fun onRequestPermissionsResult(code:Int,permissions:Array<String>,results:IntArray){
  super.onRequestPermissionsResult(code,permissions,results)
  if(code==MICROPHONE)app.player.syncMicrophone()
 }
 internal companion object {
  const val MICROPHONE=21
  private var createdActivity=false
  private val UI_VOLUME_KEYS=setOf(KeyEvent.KEYCODE_VOLUME_UP,KeyEvent.KEYCODE_VOLUME_DOWN,KeyEvent.KEYCODE_VOLUME_MUTE)
 }
 override fun onDestroy(){typingPress.shutdown();xboxUsb?.stop();app.updates?.close();inputManager?.unregisterInputDeviceListener(this);wifiLock?.close();wifiLock=null;app.existingPlayer()?.close();app.model.close();app.existingArt()?.close();super.onDestroy()}
 override fun onTrimMemory(level:Int){super.onTrimMemory(level);app.existingArt()?.onTrimMemory(level)}

 private val shortcutKeys=ShortcutKeys()
 private val shortcutHandler by lazy{Handler(mainLooper)}
 private val shortcutSelectHolds=Any()
 private fun cancelShortcutHold(){
  shortcutKeys.cancelSelect()
  shortcutHandler.removeCallbacksAndMessages(shortcutSelectHolds)
 }
 private fun openShortcuts(){
  cancelShortcutHold()
  app.ui.keysLost()
  app.ui.cue(Cue.CONFIRM)
  app.nav.shortcutsOpen=true
 }

 private val questionHold=Runnable{if(app.nav.questionBack.held(questionReachable())){app.ui.cue(Cue.CONFIRM);app.nav.noticesOpen=true}}
 /** Not over a side panel or another overlay: those keep focus to themselves, as for Select. */
 private fun questionReachable()=holdOpensList(app.nav.questionUp,app.nav.overlayOpen)

 private val statsKey=TvStatsKey()
 private fun holdStartupKey(e:KeyEvent,replay:(KeyEvent)->Unit):Boolean{
  if(!startKeys.holding)return false
  if(e.action==KeyEvent.ACTION_DOWN&&e.keyCode !in UI_VOLUME_KEYS)app.nav.startInteracted=true
  val copy=KeyEvent(e)
  return startKeys.offer{replay(copy)}
 }

 override fun dispatchKeyEvent(e:KeyEvent):Boolean {
  if(holdStartupKey(e,::dispatchKeyEvent))return true
  if(e.action==KeyEvent.ACTION_DOWN){
   if(e.keyCode !in UI_VOLUME_KEYS)app.nav.startInteracted=true
   app.ui.inputFrom(padFamilyOf(e))
  }
  // A controller's MENU is its Start (see PadMapper): only remotes toggle the stats. Decided as the stream
  // decides it, by the event, since this TV sends a controller's keys from the virtual device (-1).
  if(app.player.phase is Phase.Playing&&app.player.input.padBit(e)<0){
   val result=statsKey.key(e.keyCode,e.action,e.repeatCount,e.eventTime-e.downTime,android.view.ViewConfiguration.getLongPressTimeout())
   if(result.toggle&&!e.isCanceled)app.playSettings.changeStatsOverlay(!app.playSettings.statsOverlay)
   if(result.consume)return true
  }else statsKey.reset()
  if(app.nav.top is Route.PadTest&&app.padMonitor.key(e))return true
  if(app.padMonitor.swallow(e))return true
  val t=when{
   app.player.active->null
   e.keyCode==KeyEvent.KEYCODE_MENU->{
    val menuCode=shortcutMenuKey(app.player.input.menuBit(e))
    if(menuCode==e.keyCode)null else KeyEvent(e.downTime,e.eventTime,e.action,menuCode,e.repeatCount,e.metaState,e.deviceId,e.scanCode,e.flags,e.source)
   }
   else->MenuKeys.of(e)
  }
  val code=(t?:e).keyCode
  val down=e.action==KeyEvent.ACTION_DOWN
  // The remote's own Back: a controller's B that Android turns into Back is left out.
  if(code==KeyEvent.KEYCODE_BACK&&e.flags and KeyEvent.FLAG_FALLBACK==0){
   val action=app.nav.questionBack.key(down,e.repeatCount,questionReachable())
   if(!down||action==QuestionBack.Action.ARM)shortcutHandler.removeCallbacks(questionHold)
   if(action==QuestionBack.Action.ARM)shortcutHandler.postAtTime(questionHold,e.downTime+SELECT_HOLD_MS)
   if(action==QuestionBack.Action.SWALLOW)return true
  }
  when(shortcutKeys.key(code,down,e.repeatCount,e.isCanceled,e.deviceId,e.downTime,
   app.nav.shortcutsOpen,!app.player.active,e.eventTime-e.downTime)){
   ShortcutAction.ARM_SELECT->{
    val device=e.deviceId;val started=e.downTime
    shortcutHandler.postAtTime({
     if(shortcutKeys.selectHeld(device,started,app.nav.shortcutsOpen,!app.player.active)==ShortcutAction.OPEN)openShortcuts()
    },shortcutSelectHolds,started+SELECT_HOLD_MS)
    return true
   }
   ShortcutAction.OPEN->{openShortcuts();return true}
   ShortcutAction.CLOSE->{app.ui.cue(Cue.BACK);app.nav.shortcutsOpen=false;return true}
   ShortcutAction.CONSUME->return true
   ShortcutAction.TAP_SELECT->{
    return tapReplay(t?:e){up,action->KeyEvent.changeTimeRepeat(KeyEvent.changeAction(up,action),up.eventTime,0)}
     .map{super.dispatchKeyEvent(it)}.last()
   }
   ShortcutAction.PASS->Unit
  }
  if(app.nav.shortcutsOpen){
   triggers.key(e.deviceId,code){app.player.input.menuAnalogTriggers(e)}
   if(down&&(code==KeyEvent.KEYCODE_DPAD_UP||code==KeyEvent.KEYCODE_DPAD_DOWN)){
    val distance=44*resources.displayMetrics.density*(if(code==KeyEvent.KEYCODE_DPAD_UP)-1 else 1)
    lifecycleScope.launch{app.nav.shortcutsScroll.scrollBy(distance)}
   }
   return true
  }
  if(escapeIsBack(e.keyCode,app.player.active)){if(!down&&!e.isCanceled)onBackPressedDispatcher.onBackPressed();return true}
  if(app.player.key(e))return true
  if(app.player.typing&&app.player.active&&!app.player.menu){val bit=app.player.input.padBit(e);if(bit>=0)when(TypingKeys.route(bit,e.keyCode)){
   // Left unhandled so the keyboard moves with it; a pad of the USB driver comes straight here, past the keyboard, so its key is sent again.
   TypingKeys.Route.PASS->{if(!app.player.input.driverPads.containsKey(e.deviceId))return false;if(e.repeatCount==0)typingKey(e.keyCode,e.action==KeyEvent.ACTION_DOWN);return true}
   TypingKeys.Route.PRESS->{if(e.repeatCount==0)typingKey(KeyEvent.KEYCODE_DPAD_CENTER,e.action==KeyEvent.ACTION_DOWN);return true}
   TypingKeys.Route.CLOSE->{if(e.action==KeyEvent.ACTION_UP){typingHeld.keys.toList().forEach{typingKey(it,false)};app.player.typing=false};return true}
   TypingKeys.Route.NOTHING->return true
  }}
  // The screens read the key by the controller's own layout (MenuKeys); the stream and the test above read it raw.
  val menuEvent=t?:if(app.player.active)MenuKeys.of(e) else null
  if(triggers.key(e.deviceId,(menuEvent?:e).keyCode){app.player.input.menuAnalogTriggers(e)})return true
  // Give the Launcher screen first refusal on the real press. Unclaimed face buttons must not
  // come back as another key (for example BUTTON_Y as Space, which Compose clickable accepts).
  if(menuEvent==null)return super.dispatchKeyEvent(e)||
   (!app.player.active&&BuildConfig.LAUNCHER&&MenuKeys.isFaceButton(e.keyCode))
  MenuKeys.send(menuEvent){super.dispatchKeyEvent(it)}
  return true
 }
 override fun dispatchGenericMotionEvent(e:MotionEvent):Boolean {
  if(e.isFromSource(InputDevice.SOURCE_MOUSE)){
   if(e.action==MotionEvent.ACTION_SCROLL||e.action==MotionEvent.ACTION_BUTTON_PRESS)app.nav.startInteracted=true
   app.ui.inputFrom(null)
  }
  if(app.nav.top is Route.PadTest&&app.padMonitor.motion(e))return true
  // Outside a stream the triggers reach the screens as LT and RT keys. They are read during the
  // stream too, so a trigger still held when the overlay opens or the stream ends is not a new press.
  val keys=if(e.isFromSource(InputDevice.SOURCE_JOYSTICK)&&e.action==MotionEvent.ACTION_MOVE){
   // The pad's own trigger axes (a DualSense on the generic layout has them on RX and RY), or the usual ones.
   val own=app.player.input.menuTriggers(e)
   triggers.motion(e.deviceId,maxOf(own?.get(0)?:0f,e.getAxisValue(MotionEvent.AXIS_LTRIGGER),e.getAxisValue(MotionEvent.AXIS_BRAKE)),maxOf(own?.get(1)?:0f,e.getAxisValue(MotionEvent.AXIS_RTRIGGER),e.getAxisValue(MotionEvent.AXIS_GAS)))
  }else emptyList()
  if(app.nav.shortcutsOpen)return super.dispatchGenericMotionEvent(e)
  if(app.player.motion(e))return true
  for((code,down) in keys){
   val key=KeyEvent(e.eventTime,e.eventTime,if(down)KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP,code,0,0,e.deviceId,0,0,InputDevice.SOURCE_GAMEPAD)
   if(down){app.nav.startInteracted=true;app.ui.inputFrom(padFamilyOf(key))}
   if(!holdStartupKey(key){super.dispatchKeyEvent(it)})super.dispatchKeyEvent(key)
  }
  return super.dispatchGenericMotionEvent(e)
 }
 private val triggers=TriggerKeys()
 /** The keyboard's key presses: injected events pass the keyboard first, and injecting may not run on the main thread. */
 private val typingPress=java.util.concurrent.Executors.newSingleThreadExecutor()
 /** Down time of each key sent and not yet let go. */
 private val typingHeld=HashMap<Int,Long>()
 private fun typingKey(code:Int,down:Boolean){
  val now=SystemClock.uptimeMillis()
  val since=if(down)now.also{typingHeld[code]=it} else typingHeld.remove(code)?:return
  val k=KeyEvent(since,now,if(down)KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP,code,0)
  val input=app.player.input
  typingPress.execute{runCatching{android.app.Instrumentation().sendKeySync(k)}.onFailure{input.note("keyboard press refused: ${it::class.java.simpleName}")}}
 }
 override fun dispatchTouchEvent(e:MotionEvent):Boolean{if(startKeys.holding)return true;if(e.action==MotionEvent.ACTION_DOWN)app.nav.startInteracted=true;app.ui.inputFrom(null);return super.dispatchTouchEvent(e)}
 override fun onInputDeviceAdded(id:Int){app.player.input.deviceAdded();app.player.deviceAdded(id)}
 override fun onInputDeviceChanged(id:Int){}
 override fun onInputDeviceRemoved(id:Int){shortcutKeys.cancelSelect(id);app.player.deviceRemoved(id)}

 /** The group listens and announces while this TV is in front and plays nothing, under a multicast lock. */
 private var groupLock:android.net.wifi.WifiManager.MulticastLock?=null
 private fun groupForeground(){
  if(groupLock==null)groupLock=runCatching{applicationContext.getSystemService(android.net.wifi.WifiManager::class.java)
   ?.createMulticastLock("mygs-tv-group")?.apply{setReferenceCounted(false);acquire()}}.getOrNull()
  app.group.onForeground()
 }
 private fun groupBackground(){
  app.group.onBackground()
  runCatching{groupLock?.takeIf{it.isHeld}?.release()};groupLock=null
 }
 private fun withMulticast(block:()->Unit){
  val wifi=applicationContext.getSystemService(android.net.wifi.WifiManager::class.java)
  val lock=runCatching{wifi?.createMulticastLock("mygs-tv")?.apply{setReferenceCounted(false);acquire()}}.getOrNull()
  try{block()}finally{runCatching{if(lock?.isHeld==true)lock.release()}}
 }
}

private inline fun <T> startTrace(stage:String,block:()->T):T{
 Trace.beginSection(stage)
 try{return block()}finally{Trace.endSection()}
}

/** The Home button closes Shortcuts, Search, Notifications and the current item menu. */
internal fun closeOverlays(nav:TvNav){nav.shortcutsOpen=false;nav.searchOpen=false;nav.noticesOpen=false;if(nav.layer!=null)nav.onBack?.invoke()}
