package app.mygs.phone

import androidx.core.view.WindowInsetsControllerCompat
import androidx.core.view.WindowInsetsCompat
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.asPaddingValues
import android.content.pm.ActivityInfo
import android.os.SystemClock
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.togetherWith
import app.mygs.ui.pageMotion
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.only
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.LayoutDirection
import app.mygs.core.library.libraryFilters
import app.mygs.core.art.ArtKind
import app.mygs.ui.rememberArt
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import app.mygs.core.join.Roster
import app.mygs.core.join.parseRoster
import app.mygs.phone.devices.JoinPick
import app.mygs.phone.devices.JoinPlayer
import app.mygs.phone.devices.JoinScreen
import app.mygs.phone.devices.JoinedScreen
import app.mygs.core.library.HostStatus
import org.json.JSONObject
import app.mygs.core.library.LibraryModel
import app.mygs.core.panel.pageFeature
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.phone.controllers.EditorScreen
import app.mygs.phone.controllers.PadTestPage
import app.mygs.phone.devices.DevicesScreen
import app.mygs.phone.game.GameScreen
import app.mygs.phone.library.LibraryScreen
import app.mygs.phone.questions.QuestionToast
import app.mygs.phone.questions.QuestionWindows
import app.mygs.phone.settings.SettingsScreen
import app.mygs.core.settings.ClientSettings
import app.mygs.phone.play.PhonePlayer
import app.mygs.phone.play.PlayScreen
import app.mygs.core.virtual.VirtualControllers
import app.mygs.ui.MygsColors
import app.mygs.ui.ArtCache
import app.mygs.ui.Cue
import app.mygs.ui.LocalControls
import app.mygs.ui.LocalPadMonitor
import app.mygs.ui.Sounds
import androidx.activity.compose.LocalActivity
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.unit.IntSize
import app.mygs.ui.Frost
import app.mygs.ui.HOME_GROUND
import app.mygs.ui.LocalFrost
import app.mygs.ui.rememberHomeGradient
import androidx.compose.foundation.layout.heightIn
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import app.mygs.ui.LocalAskButton
import app.mygs.core.group.GroupController
import app.mygs.core.settings.GameStreamSettings
import app.mygs.core.settings.HostGameValues
import app.mygs.core.asks.AskCenter
import app.mygs.core.asks.HostNotice
import app.mygs.core.asks.HostNotices
import app.mygs.core.asks.NoticeOpens
import app.mygs.core.asks.AskReads
import app.mygs.core.updates.ClientUpdates
import app.mygs.core.updates.updateTitle
import app.mygs.core.join.CloseWay
import app.mygs.core.join.closeUnpaired
import app.mygs.core.join.closeGame as mygsCloseGame
import app.mygs.core.join.swapPlayers as mygsSwapPlayers
import app.mygs.phone.questions.QuestionReads
import app.mygs.phone.downloads.DownloadsScreen
import app.mygs.ui.rememberArtFrame
import app.mygs.ui.FadingBackdrop
import app.mygs.ui.PageMotion
import app.mygs.ui.PadKeysInDialog

sealed interface Route {
 data object Library:Route
 data class Game(val key:String):Route
 data object Downloads:Route
 data object Devices:Route
 data object Settings:Route
 data class Editor(val id:String):Route
 /** A controller attached to the phone, by input device id, on its live test page. */
 data class PadTest(val deviceId:Int,val name:String):Route
 data object Playing:Route
 /** Devices' Join: pick the controller, then play the game running on [hostId] as that controller. */
 data class Join(val hostId:String):Route
}

/** The top bar's tabs, in order; LB and RB move along them. */
val TABS=listOf(Route.Settings,Route.Library,Route.Downloads,Route.Devices)

/** The key focus goes to on entering a library layout: [wanted] while it is still shown, else the first. */
fun focusKey(keys:List<String>,wanted:String):String? = wanted.takeIf{it in keys}?:keys.firstOrNull()

/** The back stack: a tab at the bottom, the screens opened from it above. */
class PhoneNav {
 var stack by mutableStateOf(listOf<Route>(Route.Library));private set
 val top get()=stack.last()
 /** Back on Library: the leave question is open. */
 var leaving by mutableStateOf(false)
 /** The Library's search text and Filter & sort, opened from the top bar; another tab clears them, a game page keeps them. */
 var searching by mutableStateOf(false)
 var query by mutableStateOf("")
 var filterOpen by mutableStateOf(false)
 /** The game page's open sheet: [VARIANTS], [PANEL] or [CONTROLLER]; Back closes it before the page. */
 var gameSheet by mutableStateOf<String?>(null)
 /** The title whose game page opened last: the Grid gives it focus again on return. */
 var lastOpened by mutableStateOf("")
 /** Devices: the member whose sheet is open, by id; Back closes it before the tab. */
 var hostSheet by mutableStateOf<String?>(null)
 /** Devices: Add device, or More (rename, leave), is open, from the top bar; Back closes them through [devicesBack]. */
 var addOpen by mutableStateOf(false)
 var devicesMore by mutableStateOf(false)
 /** Devices: the on-screen controller whose actions sheet is open, by id; Back closes it before the tab. */
 var controllerSheet by mutableStateOf<String?>(null)
 /** Devices: the New controller sheet is open. */
 var newOpen by mutableStateOf(false)
 /** Settings: the open category's id. */
 var settingsCat by mutableStateOf("app")
 /** Settings: a category is open; false is the list of them, on which the tab opens. Another tab brings the list back. */
 var settingsOpen by mutableStateOf(false)
 /** A setting's open list ([app.mygs.ui.SettingMenuHost]) closes with this: true puts focus back on its row. Back closes it first; another screen closes it without focus. */
 var menuClose:((Boolean)->Unit)?=null
 /** Settings, while shown: leaves an open emulator's page and returns true, or false when none is open. */
 var settingsBack:(()->Boolean)?=null
 /** Devices, while shown: closes an open join dialog or edit and returns true, or false when none is open. */
 var devicesBack:(()->Boolean)?=null
 /** The layout editor, while shown: closes what it has open or asks about unsaved changes and returns true, or false to leave. */
 var editorBack:(()->Boolean)?=null
 /** Right-side sheets open now ([RightSheet]): LB and RB leave the tab alone, and the screen behind does not take focus. */
 var sheets by androidx.compose.runtime.mutableIntStateOf(0)
 /** A top-bar tab holds a controller's focus: a page opened by moving along the tabs leaves it there. */
 var inTabs=false
 /** A tab replaces the stack; any other screen opens above the current one. */
 fun go(r:Route){
  menuClose?.let{menuClose=null;it(false)}
  leaving=false;gameSheet=null;hostSheet=null;controllerSheet=null;newOpen=false;addOpen=false;devicesMore=false
  if(r in TABS&&r!=Route.Settings)settingsOpen=false
  if(r in TABS&&r!=Route.Library){searching=false;query="";filterOpen=false;allDevices()}
  if(r !in TABS)inTabs=false
  if(r is Route.Game)lastOpened=r.key
  stack=if(r in TABS)listOf(r) else stack+r
 }
 /** Ends a device's Browse games: the Library shows every device's again. True when one narrowed it. */
 private fun allDevices():Boolean=libraryFilters.host.isNotEmpty().also{if(it)libraryFilters=libraryFilters.copy(host="")}
 /** False on Library: nothing is left, so the leave question opens. Filter & sort, an open search, then a device's Browse games, close first. */
 fun back():Boolean {
  if(leaving){leaving=false;return true}
  // Cleared before it runs: the list's own unbinding comes a frame later, and the next Back must not land on it.
  menuClose?.let{menuClose=null;it(true);return true}
  if(editorBack?.invoke()==true)return true
  if(devicesBack?.invoke()==true)return true
  if(settingsBack?.invoke()==true)return true
  if(top==Route.Settings&&settingsOpen){settingsOpen=false;return true}
  if(hostSheet!=null){hostSheet=null;return true}
  if(newOpen){newOpen=false;return true}
  if(controllerSheet!=null){controllerSheet=null;return true}
  if(filterOpen){filterOpen=false;return true}
  if(gameSheet!=null){gameSheet=null;return true}
  if(searching&&top==Route.Library){searching=false;query="";return true}
  if(stack.size>1){stack=stack.dropLast(1);return true}
  if(top==Route.Library&&allDevices())return true
  if(top!=Route.Library){stack=listOf(Route.Library);return true}
  leaving=true
  return false
 }
 /** The stream ended: its game page takes the play screen's place; a screen opened above it (the layout editor) stays on top. */
 fun leftPlay(key:String){
  val i=stack.indexOf(Route.Playing)
  // Not on the play screen yet (a start that failed at once): the game page opens above, where its words show.
  if(i<0){if(top!=Route.Game(key))stack=stack+Route.Game(key);return}
  stack=if(stack.getOrNull(i-1)==Route.Game(key))stack.filterIndexed{j,_->j!=i} else stack.toMutableList().also{it[i]=Route.Game(key)}
 }
 /** The join ended: back to where Join was chosen. */
 fun leftJoin(){if(stack.size>1)stack=stack.filter{it !is Route.Join}}
 /** LB (-1) and RB (+1) on a tab; false when not on a tab, at the end, or while a sheet or a list is open. */
 fun shift(d:Int):Boolean {
  if(stack.size>1||sheets>0||menuClose!=null)return false
  val next=TABS.getOrNull(TABS.indexOf(top)+d)?:return false
  go(next);return true
 }
 companion object { const val VARIANTS="variants";const val PANEL="panel";const val CONTROLLER="controller" }
}

/** Whether Play of [game] asks its host first: never a Resume, nor a Play that answers the host's own launch question. */
internal fun asksFirst(game:Game,launchAction:String?)=game.asks&&launchAction==null&&!game.isPlaying

/** Everything the phone's screens use. Created by [PhoneActivity]. */
class PhoneApp(
 val model:LibraryModel,val group:GroupController,val settings:ClientSettings,val virtuals:VirtualControllers,
 val art:ArtCache,val player:PhonePlayer,val sounds:Sounds,
 /** Live input of the phone's own controller under test, fed by [PhoneActivity]. */
 val padMonitor:LocalPadMonitor,
 /** Runs a block on the UI thread (art loads, [rememberArt]). */
 val post:(()->Unit)->Unit,
 val exit:()->Unit,
 /** Starts the stream of [Game] (probe, controller, service): the activity's. */
 private val startPlay:(Title,Game,String?)->Unit={_,_,_->},
 /** The phone as one controller in a host's running game. */
 val joiner:JoinPlayer,
 /** Joins the game running on a host with the picked controller (connection, service): the activity's. */
 private val startJoin:(String,JoinPick)->Unit={_,_->},
 /** Each game's own play overlay values over Settings' defaults: the cache of [hostValues]. */
 val games:GameStreamSettings,
 /** The hosts' copies of each game's own values for this phone. */
 val hostValues:HostGameValues,
 /** The questions that showed by themselves before this start, and where they are kept. */
 seenAsks:List<String> = emptyList(),
 keepAsks:(List<String>)->Unit={},
 /** One line over the app for a moment: what an answer did. */
 private val say:(String)->Unit={},
){
 /** A stream or a joined controller runs: nothing is read or shown meanwhile. */
 val playing get()=player.active||joiner.active
 fun onlineHosts()=model.views.filter{it.status==HostStatus.ONLINE}.map{it.host.id to it.host.name}
 /** The hosts' open questions and the group's join request. */
 val asks=AskCenter(model::pageFeature,::onlineHosts,model::submit,post,{playing},seenAsks,keepAsks,{a,d->
  d.message?.let(say)
  val id=a.ask.game
  if(d.play&&id!=null)model.titles.forEach{t->t.copies.firstOrNull{it.hostId==a.hostId&&it.id==id}?.let{startPlay(t,it,null)}}
 },{cue(Cue.ERROR)},{ms,block->android.os.Handler(android.os.Looper.getMainLooper()).postDelayed(block,ms)})
 /** The hosts' other notifications. */
 val notices=HostNotices(model::pageFeature,::onlineHosts,model::submit,post){asks.refresh(it)}
 val askReads=AskReads(asks,notices){playing}
 /** The family of the controller that sent the last key; null after a key of none. */
 var padFamily by mutableStateOf<String?>(null)
 var updates by mutableStateOf<ClientUpdates?>(null)
 /** The newer version whose toast shows; its card stays in the notifications. */
 var updateToast by mutableStateOf<String?>(null)
 fun tellUpdate(version:String?){
  updateToast=version
  notices.say(version?.let{HostNotice("","MyGS","update:$it",updateTitle(it),"",System.currentTimeMillis(),false,"info",NoticeOpens.UPDATE,job=true)})
 }
 /** A notice's Update: it starts, and Downloads shows how far it is. */
 fun startUpdate(){updates?.row()?.act?.invoke();go(Route.Downloads)}
 /** A Microphone row was switched on: the activity asks for the permission. */
 var askMicrophone:()->Unit={}
 /** The playing game's values ([games]): the stream and the in-game panel read and change these. */
 var playSettings by mutableStateOf(settings)
 val nav=PhoneNav()
 fun go(r:Route)=nav.go(r)
 fun back():Boolean=nav.back()
 var searching by nav::searching
 var query by nav::query
 var filterOpen by nav::filterOpen
 /** The Library's places, kept while a game page is open. */
 val libraryGrid=LazyGridState()
 val libraryRow=LazyListState()
 /** How the Library was last drawn: upright (Grid) or sideways (Shelf); null before it was. */
 var libraryUpright:Boolean?=null
 /** The Downloads page's place. */
 val downloadsList=LazyListState()
 /** The top bar's Filter chip: focus goes back to it when Filter & sort closes, if it opened it ([filterByChip]); else to the cover. */
 val filterChip=FocusRequester()
 var filterByChip=false
 /** The title the Shelf shows, and the Grid last focused or opened, by key; empty is the first tile. */
 var chosen by mutableStateOf("")
 /** The Library's chosen game, set while Library is on top; behind every launcher screen but a game page, which shows its own ([backdropOf]). */
 var backdrop by mutableStateOf<Game?>(null)
 /** The width the Library last drew its covers at: kept for the next start's first page, and the covers ahead are decoded at it. */
 var tilePx by mutableStateOf(0)
 /** The backdrop's last loaded picture, kept here so coming back from a game or the editor does not fade in from plain. */
 var backdropImage by mutableStateOf<androidx.compose.ui.graphics.ImageBitmap?>(null)
 /** Where the words of a game's page upright begin while it is not scrolled, in pixels from the window's top; 0 until it is laid out. */
 var pageWords by androidx.compose.runtime.mutableFloatStateOf(0f)
 /** Whose picture [backdropImage] is, as host/game. */
 var backdropId:String?=null
 /** The game the backdrop shows once its choice has settled; logos measure their halo against its art. */
 var backdropShown by mutableStateOf<Game?>(null)
 /** Play or Resume, from the Library and the game page; [game] is the copy to play. */
 fun play(title:Title,game:Game=title.best(model.playFirst,model::online),launchAction:String?=null){
  // A new start of a game whose extension asks: its host is asked first, and Play goes on whatever comes of it.
  if(asksFirst(game,launchAction)&&!playing&&model.online(game.hostId))asks.beforePlay(game.hostId,game.id){startPlay(title,game,launchAction)}
  else {asks.dropPlay();startPlay(title,game,launchAction)}
 }
 /** What each paired host runs now, by host id ([pollRosters]); Devices shows Join on a joinable one. */
 var rosters by mutableStateOf(mapOf<String,Roster>());private set
 /** Asks every online host for its running game, on the model's threads; a host no longer online loses its roster. */
 fun pollRosters(){
  val online=model.views.filter{it.status==HostStatus.ONLINE}.map{it.host.id}
  rosters=rosters.filterKeys{it in online}
  online.forEach(::pollRoster)
 }
 /** Asks [hostId] for its running game, on the model's threads. */
 fun pollRoster(hostId:String)=model.submit{
  val r=model.feature(hostId,"GET","/mygs/v1/controller-session")?.takeIf{it.status==200}?.let{parseRoster(JSONObject(String(it.body)))}
  post{rosters=if(r==null)rosters-hostId else rosters+(hostId to r)}
 }
 /** Close game on the game page: the game running on [hostId], whichever device shows it, over [live] when this one plays it; [done] gets null or why not. */
 fun closeGame(hostId:String,live:CloseWay?=null,done:(String?)->Unit){
  val h=model.host(hostId)?:return closeUnpaired(live,done)
  // Shown as closed at once; the host's answer can take as long as its cloud saves.
  val game=model.views.firstOrNull{it.host.id==hostId}?.games?.firstOrNull{it.isPlaying}?.name.orEmpty()
  model.closed(hostId);rosters=rosters-hostId
  mygsCloseGame(h,game,live){why->if(why!=null)model.closeFailed(hostId) else model.refresh();done(why);pollRoster(hostId)}
 }
 init{player.closeOnHost={id,live->closeGame(id,live){why->if(why!=null){player.closeFailed(why);cue(Cue.ERROR)}}}}
 /** Swap players [a] and [b] of the game running on [hostId], as of its last roster; [done] gets null or why not. */
 fun swapPlayers(hostId:String,a:Int,b:Int,done:(String?)->Unit){
  val h=model.host(hostId)?:return done("The host is no longer paired")
  val r=rosters[hostId]?:return done("The game is no longer running")
  mygsSwapPlayers(h,r,a,b){done(it);pollRoster(hostId)}
 }
 /** Join a game running on [hostId] as a controller: the controller pick first. */
 fun join(hostId:String){joiner.message=null;go(Route.Join(hostId))}
 fun joinWith(hostId:String,pick:JoinPick)=startJoin(hostId,pick)
 /** When a direction key last went down (uptime ms): focus that follows it plays a cue. */
 @Volatile var lastMoveAt=0L
 /** A tap and a controller press sound the same. */
 fun cue(c:Cue)=sounds.play(c)
 /** The entry items of the screens and sheets shown now ([EntryFocus]). */
 val entries=mutableListOf<Entry>()
 /** Something in the launcher holds focus; false in touch mode until a controller is used. */
 var focusInside=false
 /** Focuses the open sheet's or the screen's entry item; false when there is none to focus. */
 fun enter():Boolean=entryOf(entries)?.focus?.invoke()==true
}
val LocalPhone=staticCompositionLocalOf<PhoneApp>{error("no phone app")}

/**
 * Whether the app lies sideways however the phone is held: from Play on, through the loading page and the stream, while a join runs ([joined]) and in the layout editor. Everything else turns with the phone, within its rotation lock.
 */
internal fun lies(top:Route,joined:Boolean)=when(top){Route.Playing,is Route.Editor->true;is Route.Join->joined;else->false}

@Composable
fun PhoneRoot(app:PhoneApp){
 val window=LocalActivity.current?.window
 val upright=LocalConfiguration.current.let{it.screenHeightDp>it.screenWidthDp}
 val lies=lies(app.nav.top,app.joiner.active)
 val activity=LocalActivity.current
 LaunchedEffect(lies){activity?.requestedOrientation=if(lies)ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE else ActivityInfo.SCREEN_ORIENTATION_USER}
 // The clock and the battery show upright, as in any app; sideways, and over a game, the app has the whole screen.
 val bars=upright&&app.nav.top !is Route.Playing&&app.nav.top !is Route.Join&&app.nav.top !is Route.Editor
 LaunchedEffect(bars){window?.let{w->WindowInsetsControllerCompat(w,w.decorView).run{WindowInsetsCompat.Type.systemBars().let{if(bars)show(it) else hide(it)}}}}
 CompositionLocalProvider(LocalUpright provides upright,LocalPhone provides app,LocalControls provides phoneControls(app),LocalFrost provides remember(window){window?.let{Frost(it)}},LocalAskButton provides PHONE_ANSWER){
  // Whether anything holds focus, for the root rule ([entersFirst]).
  Box(Modifier.fillMaxSize().onFocusChanged{app.focusInside=it.hasFocus}){Screens(app)}
  QuestionReads(app)
 }
}

@Composable
private fun Screens(app:PhoneApp){
  val nav=app.nav
  fun goBack(){app.cue(Cue.BACK);app.back()}
  BackHandler{goBack()}
  // The stream takes the whole screen, outside the launcher's edges.
  if(nav.top==Route.Playing){PlayScreen(app);return}
  // A join takes the whole screen once it starts; the controller pick sits in the launcher.
  if(nav.top is Route.Join&&app.joiner.active){JoinedScreen(app);return}
  // The editor takes the whole screen too: its layout is placed on the play area.
  (nav.top as? Route.Editor)?.let{EditorScreen(app,it.id);return}
  Box(Modifier.fillMaxSize().background(MygsColors.Background).onPreviewKeyEvent{e->
   val down=e.type==KeyEventType.KeyDown
   when(e.key){
    Key.DirectionUp,Key.DirectionDown,Key.DirectionLeft,Key.DirectionRight->{if(down)app.lastMoveAt=SystemClock.uptimeMillis();false}
    // B is Back; consumed whole so Android does not also send it as the system Back key.
    Key.ButtonB->{if(!down)goBack();true}
    // Once per press: a held shoulder does not run along the tabs.
    Key.ButtonL1,Key.ButtonR1->{if(down&&e.nativeKeyEvent.repeatCount==0&&nav.shift(if(e.key==Key.ButtonR1)1 else -1))app.cue(Cue.PAGE);nav.top in TABS}
    // Select opens the notifications on every screen but a game (docs/design.md section 3).
    Key.ButtonSelect->{if(!down){app.cue(Cue.CONFIRM);app.asks.openList()};true}
    else->false
   }
  }){
   Backdrop(app,backdropOf(app,nav.top),nav.top==Route.Library||nav.top is Route.Game,page=nav.top is Route.Game,whole=LocalUpright.current&&nav.top is Route.Game)
   // The cutout's width on both sides, so the bar sits the same whichever way the phone is turned.
   val density=LocalDensity.current
   val cut=WindowInsets.displayCutout
   val side=with(density){maxOf(cut.getLeft(density,LayoutDirection.Ltr),cut.getRight(density,LayoutDirection.Ltr)).toDp()}
   val upright=LocalUpright.current
   val tab=nav.top in TABS
   // Upright the bar floats over a main page, which runs on to the screen's end; the other pages stop at the system's bar.
   val ends=if(!upright)cut.only(WindowInsetsSides.Vertical) else WindowInsets.statusBars.union(cut).only(WindowInsetsSides.Top).let{if(tab)it else it.union(WindowInsets.navigationBars.only(WindowInsetsSides.Bottom))}
   val room=Modifier.fillMaxSize().windowInsetsPadding(ends).padding(horizontal=side+Phone.EdgeX)
   val under=if(upright&&tab)BAR_ROOM+WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() else 0.dp
   CompositionLocalProvider(LocalBottomRoom provides under){
   Column(room){
    val top=nav.top
    if(top in TABS){if(upright)PageHead(app,top) else TopBar(app,top)}
    Box(Modifier.weight(1f).fillMaxWidth()){
     // Cross-faded through one alpha-multiplying layer per page ([pageMotion]): no offscreen buffer per page.
     AnimatedContent(top,transitionSpec={EnterTransition.None togetherWith ExitTransition.None using null},label="screen"){r->
      Box(Modifier.pageMotion(this,{PAGE_FADE},Motion.Easing)){
      when(r){
       Route.Library->LibraryScreen(app)
       Route.Downloads->DownloadsScreen(app)
       Route.Devices->DevicesScreen(app)
       is Route.PadTest->PadTestPage(app,r)
       Route.Settings->SettingsScreen(app)
       is Route.Game->GameScreen(app,r.key)
       is Route.Editor->{}
       Route.Playing->{}
       is Route.Join->JoinScreen(app,r.hostId)
      }
      }
     }
    }
   }
   }
   // A panel is a page of its own upright: the bar is away under it.
   if(upright&&tab&&nav.sheets==0)BottomBar(app,nav.top)
   Box(room){QuestionToast(app)}
  }
  QuestionWindows(app)
  if(nav.leaving)LeaveDialog(app)
}

/**
 * The game behind the launcher for [top]: a game page's own (the copy that plays first; a Variants pick keeps the
 * title's art), else the Library's chosen one ([PhoneApp.backdrop]).
 */
fun backdropOf(app:PhoneApp,top:Route):Game? =
 (top as? Route.Game)?.let{r->app.model.titles.firstOrNull{it.key==r.key}?.best(app.model.playFirst,app.model::online)}?:app.backdrop

/** Backgrounds are decoded at the host's backdrop width: a phone screen is wider, so a screen-wide decode only upscales that copy at four times the memory. */
const val BACKDROP_PX=1280

/**
 * [game]'s background under a scrim, decoded [BACKDROP_PX] wide, on the pages that show a game ([art]). In the Library the last
 * loaded picture stays until the next one has loaded, so a change cross-fades between pictures. A game's own page ([page])
 * never shows another game's: it starts with its own cover, blurred, and its background comes over that. The other pages, and
 * a game without a picture, have the launcher's calm colour fields. [whole]: a game's page upright,
 * where the cover fills the width.
 */
@Composable
private fun Backdrop(app:PhoneApp,game:Game?,art:Boolean,page:Boolean=false,whole:Boolean=false){
 Fields()
 // Settle first: moving fast past covers never decodes their backgrounds. A game that was opened is not passed by.
 LaunchedEffect(game,page){if(!page)kotlinx.coroutines.delay(Motion.PEER.toLong());app.backdropShown=game}
 val shown=if(page)game else app.backdropShown
 val id=shown?.let{"${it.hostId}/${it.id}"}
 // A late "no background" for a game no longer shown must not clear the newer one's picture.
 val now by rememberUpdatedState(shown);val g=shown
 val own=rememberArtFrame(app.art,shown,ArtKind.BACKGROUND,BACKDROP_PX,app.post){if(now==g)app.backdropImage=null}
 val cover=rememberPageCover(app,game.takeIf{page})
 val picture=if(!page)app.backdropImage else {
  val waits=own.image==null&&own.pending&&app.backdropId!=id
  val standIn=remember(waits,cover.image.takeIf{waits}){if(waits)cover.image?.let(::blurred) else null}
  pagePicture(own.image,app.backdropImage,app.backdropId==id,own.pending){standIn}
 }
 LaunchedEffect(own.image,picture,id,page){if(page)app.backdropImage=picture else if(own.image!=null)app.backdropImage=own.image else return@LaunchedEffect;app.backdropId=id}
 // Dark at the top for the bar, at the bottom for the covers, and at the left for the words.
 val ground=MygsColors.Background;val upright=LocalUpright.current
 val side=remember{Brush.horizontalGradient(0f to MygsColors.Background.copy(alpha=SCRIM_SIDE),SIDE_END to Color.Transparent)}
 val shows=animateFloatAsState(if(art&&picture!=null)1f else 0f,Motion.drill(),label="art")
 val fills=whole&&cover.image==null&&!cover.waiting
 // Pictures and scrims in one draw node ([FadingBackdrop]): a change cross-fades with no offscreen layer. Another game's page starts anew: nothing of the last one fades out in it.
 Box(Modifier.graphicsLayer{alpha=shows.value;compositingStrategy=CompositingStrategy.ModulateAlpha}){androidx.compose.runtime.key(id.takeIf{page}){FadingBackdrop(picture,if(fills)1f else BACKDROP_ALPHA,Motion.drill(),MygsColors.Background){
  if(fills)drawRect(Brush.verticalGradient(0f to ground.copy(alpha=0.25f),0.2f to Color.Transparent,0.4f to Color.Transparent,0.68f to ground.copy(alpha=0.75f),1f to ground.copy(alpha=0.95f)))
  else {drawRect(Brush.verticalGradient(listOf(MygsColors.Background.copy(alpha=SCRIM_TOP),MygsColors.Background.copy(alpha=SCRIM_MID),MygsColors.Background.copy(alpha=SCRIM_BOTTOM))));if(!upright)drawRect(side)}
 }}}
 PageCoverLayer(cover.image.takeIf{whole},whole){app.pageWords}
}
/** The cover of a game's page upright; it fades away with the page. */
@Composable
private fun PageCoverLayer(cover:androidx.compose.ui.graphics.ImageBitmap?,whole:Boolean,words:()->Float){
 var last by remember{mutableStateOf<androidx.compose.ui.graphics.ImageBitmap?>(null)}
 // Leaving, the page's cover stays for its way out; a page still waiting for its own has none.
 val drawn=cover?:last.takeIf{!whole}
 LaunchedEffect(drawn){last=drawn}
 val round=rememberCoverRound(drawn)
 val shows=animateFloatAsState(if(cover!=null)1f else 0f,Motion.drill(),label="cover")
 val ground=MygsColors.Background
 val top=androidx.compose.foundation.layout.WindowInsets.safeDrawing.getTop(androidx.compose.ui.platform.LocalDensity.current).toFloat()
 if(drawn!=null&&round!=null)androidx.compose.foundation.Canvas(Modifier.fillMaxSize().graphicsLayer{alpha=shows.value}){
  drawRect(ground)
  drawPageCover(drawn,round,top)
  // Dark under the clock, and from the page's first words down.
  drawRect(Brush.verticalGradient(listOf(ground.copy(alpha=0.3f),Color.Transparent),endY=110.dp.toPx()))
  val h=size.height;val words=(words().takeIf{it>0f}?:(h-215.dp.toPx())).coerceIn(0f,h-1f);val start=words-120.dp.toPx()
  drawRect(Brush.verticalGradient(0f to Color.Transparent,(words-start)/(h-start) to ground.copy(alpha=0.72f),1f to ground.copy(alpha=0.95f),startY=start,endY=h))
 }
}
/** The launcher's calm colour fields over their ground. */
@Composable
internal fun Fields(){
 val fields=rememberHomeGradient()
 Canvas(Modifier.fillMaxSize()){
  drawRect(Color(HOME_GROUND))
  fields?.let{drawImage(it,dstSize=IntSize(size.width.toInt(),size.height.toInt()),alpha=FIELDS_ALPHA)}
 }
}
/** The colour fields' strength over their ground: the launcher's behind its own rows. */
private const val FIELDS_ALPHA=0.6f
/** The background's strength; its scrims' top and bottom, at the left edge and where that one ends (a fraction of the width). */
private const val BACKDROP_ALPHA=0.7f
private const val SCRIM_TOP=0.6f
private const val SCRIM_MID=0.35f
private const val SCRIM_BOTTOM=0.9f
private const val SCRIM_SIDE=0.85f
private const val SIDE_END=0.6f
/** A page change on the phone: a short cross-fade, no move. */
private val PAGE_FADE=PageMotion(Motion.MICRO,Motion.MICRO)

/** Back on Library: leave MyGS, or stay; focus on Leave, so A leaves and B stays ([Confirm.LEAVE_MYGS]). */
@Composable
private fun LeaveDialog(app:PhoneApp){
 val stay={app.nav.leaving=false}
 Dialog(onDismissRequest=stay){
  PadKeysInDialog()
  val leave=remember{FocusRequester()};val cancel=remember{FocusRequester()}
  DialogFocus(if(Confirm.LEAVE_MYGS.onAction)leave else cancel)
  Column(Modifier.solid(MygsColors.Line).padding(16.dp).dialogKeys(stay),
   verticalArrangement=Arrangement.spacedBy(12.dp)){
   BasicText("Leave MyGS?",style=Phone.ScreenTitle)
   Row(horizontalArrangement=Arrangement.spacedBy(8.dp)){
    DialogButton("Leave",Answer.MAIN,Modifier.focusRequester(leave)){app.exit()}
    DialogButton("Stay",Answer.PLAIN,Modifier.focusRequester(cancel),Cue.BACK){stay()}
   }
  }
 }
}

/** What an answer in a question's window is: the one it opens on, another, one that loses something, or one that cannot be used yet. */
enum class Answer{MAIN,PLAIN,DANGER,OFF}
/**
 * An answer's fill and ink. With touch nothing is focused and the main one is filled; with a controller only the focused
 * one is, as in the launcher; the others have the [rest] fill, lighter than what they stand on. A dangerous one has red words, and a red fill only while focused.
 */
internal fun answerLook(a:Answer,focused:Boolean,touch:Boolean,rest:Color=MygsColors.Raised):Pair<Color,Color> =when{
 a==Answer.OFF->rest to MygsColors.Muted
 a==Answer.DANGER->if(focused)MygsColors.DangerFill to MygsColors.Foreground else rest to MygsColors.Danger
 focused||touch&&a==Answer.MAIN->MygsColors.Accent to MygsColors.OnAccent
 else->rest to MygsColors.Foreground
}

@Composable
fun AnswerButton(label:String,answer:Answer,modifier:Modifier,cue:Cue=Cue.CONFIRM,rest:Color=MygsColors.Raised,onClick:()->Unit){
 var focused by remember{mutableStateOf(false)}
 val (fill,ink)=answerLook(answer,focused,LocalInputModeManager.current.inputMode==InputMode.Touch,rest)
 Box(modifier.onFocusChanged{focused=it.isFocused}.phoneFocus(onClick,cue=cue,look=PhoneLook.FILL).clip(RoundedCornerShape(Phone.ControlRadius)).background(fill).heightIn(min=Phone.RowHeight).padding(horizontal=8.dp,vertical=4.dp),contentAlignment=Alignment.Center){
  BasicText(label,style=Phone.Row.copy(color=ink,fontWeight=FontWeight.SemiBold,textAlign=TextAlign.Center),maxLines=2)
 }
}
@Composable
fun DialogButton(label:String,answer:Answer,modifier:Modifier,cue:Cue=Cue.CONFIRM,onClick:()->Unit)=AnswerButton(label,answer,modifier.width(112.dp),cue,onClick=onClick)
/** The same button in the windows and cards the phone shares with the TV. */
private val PHONE_ANSWER:@Composable (String,Modifier,Boolean,Boolean,Color,()->Unit)->Unit={label,modifier,main,danger,rest,press->
 AnswerButton(label,if(danger)Answer.DANGER else if(main)Answer.MAIN else Answer.PLAIN,modifier,rest=rest,onClick=press)
}
