package app.mygs.receiver.tv

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.togetherWith
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.graphics.graphicsLayer
import app.mygs.core.art.*
import app.mygs.core.hosts.*
import app.mygs.core.library.*
import app.mygs.core.panel.pageFeature
import app.mygs.core.pads.*
import app.mygs.core.stream.*
import app.mygs.ui.*
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import kotlin.math.roundToInt
import app.mygs.receiver.BuildConfig
import app.mygs.core.group.GroupController
import app.mygs.core.settings.GameStreamSettings
import app.mygs.core.settings.HostGameValues
import app.mygs.core.updates.ClientUpdates
import app.mygs.ui.MygsLogo
import app.mygs.core.panel.PageReadCache
import app.mygs.core.settings.ClientSettings
import app.mygs.core.join.Roster
import app.mygs.core.join.parseRoster
import app.mygs.core.join.CloseWay
import app.mygs.core.join.closeUnpaired
import app.mygs.core.join.closeGame as mygsCloseGame
import app.mygs.core.join.swapPlayers as mygsSwapPlayers
import app.mygs.core.panel.PageFeature
import app.mygs.core.asks.AskCenter
import app.mygs.core.asks.HostNotices
import app.mygs.core.asks.AskReads
import app.mygs.receiver.DecodeSupport
import app.mygs.core.library.Filters

/** MyGS TV: Settings sits first, left of Library, as on the desktop. MyGS Launcher: Library is Home, Controllers has its own tab and Settings is an icon on the right. Both open on Library. */
enum class Tab(private val name_:String,val glyph:Glyph){ SETTINGS("Settings",Glyph.SETTINGS), LIBRARY("Library",Glyph.GRID), DOWNLOADS("Downloads",Glyph.DOWNLOAD), CONTROLLERS("Controllers",Glyph.PAD), DEVICES("Devices",Glyph.DEVICES);
 fun label(launcher:Boolean=BuildConfig.LAUNCHER)=if(this==LIBRARY&&launcher)"Home" else name_
 fun glyph(launcher:Boolean=BuildConfig.LAUNCHER)=if(this==LIBRARY&&launcher)Glyph.HOME else glyph
}
/** The tabs in the bar, in order. */
fun barTabs(launcher:Boolean=BuildConfig.LAUNCHER)=
 if(launcher)listOf(Tab.LIBRARY,Tab.DOWNLOADS,Tab.CONTROLLERS,Tab.DEVICES) else listOf(Tab.SETTINGS,Tab.LIBRARY,Tab.DOWNLOADS,Tab.DEVICES)
/** LB or RB from [from]: the neighbour in the bar, none past its ends; from a page outside the bar (the launcher's Settings), Home. */
fun nextTab(from:Tab,by:Int,launcher:Boolean=BuildConfig.LAUNCHER):Tab?{
 val tabs=barTabs(launcher);val i=tabs.indexOf(from)
 return if(i<0)Tab.LIBRARY else tabs.getOrNull(i+by)
}
/** A tab's place in the bar, for the direction pages slide in; Settings outside the bar sits after it. */
internal fun tabPlace(t:Tab)=barTabs().indexOf(t).let{if(it<0)barTabs().size else it}

/** A controller to test: one attached to this TV, or one a host reports. */
sealed interface PadRef {
 data class Local(val deviceId:Int,val name:String):PadRef
 data class Remote(val hostId:String,val padId:String,val name:String,val hostName:String,val family:String="generic"):PadRef
}

sealed interface Route {
 data class Home(val tab:Tab):Route
 data class Game(val key:String):Route
 data class Device(val hostId:String):Route
 data class PadTest(val pad:PadRef):Route
}
private fun Route.depth()=when(this){is Route.Home->0;is Route.Game,is Route.Device->1;is Route.PadTest->2}

/** One choice of the game [key] in the system search: the same game chosen again is a new one. */
class ShelfPick(val key:String)

/** The back stack, remembered focus per screen, and the library's scroll position. */
class TvNav {
 var stack by mutableStateOf(listOf<Route>(Route.Home(Tab.LIBRARY)));private set
 val top get()=stack.last()
 var forward=true;private set
 val focus=mutableStateMapOf<String,String>()
 /** The items each screen shows now, so a remembered item that is gone falls back to the first. */
 val present=mutableMapOf<String,MutableSet<String>>()
 val libraryGrid=LazyGridState()
 /** The Shelf's row of covers, and its page: the row, then the selected game's buttons and details. */
 val libraryShelf=androidx.compose.foundation.lazy.LazyListState()
 val shelfPage=androidx.compose.foundation.lazy.LazyListState()
 /** MyGS Launcher: a layer drawn over the whole screen (an app's anchored menu), or null. */
 var layer by mutableStateOf<(@Composable ()->Unit)?>(null)
 /** MyGS Launcher: where the search bar is on screen, so the search grows out of it. */
 var searchFrom by mutableStateOf<androidx.compose.ui.geometry.Rect?>(null)
 /** MyGS Launcher: the bar's Search tool on screen; the bar's Search and X open the search from it, never from a row tool's old anchor. */
 var barSearch:androidx.compose.ui.geometry.Rect?=null
 /** The item focused last among the bar's and the screens' [remembered] ones: the search and the notifications give focus back to it. */
 var lastFocused:FocusRequester?=null
 /** MyGS Launcher: the screen item (not the bar's) focused last among the [remembered] ones: Down from the bar goes back to it. */
 var lastScreenFocused:FocusRequester?=null
 /** Each [remembered] item on screen, by screen and item, so focus can pass to a neighbour when the focused one leaves. */
 internal val spots=mutableMapOf<String,MutableMap<String,FocusSpot>>()
 /** The focused item that just left (an app removed, a download done): a neighbour takes focus ([RefocusAfterLoss]). */
 internal var lost by mutableStateOf<LostFocus?>(null)
 /** The item focused as the search or the notifications opened; they give focus back to it when they close. */
 var overlayFrom:FocusRequester?=null
 /** MyGS Launcher: raised by [goHome] on the Apps row: Home scrolls its rows back to their start and focuses the first app. */
 var homeReset by mutableStateOf(false)
 fun openBarSearch(){searchFrom=barSearch;searchOpen=true}
 /** MyGS Launcher: what the system search looks through: everything, or only apps or games when a row's Search tool opened it ([RowTools]). */
 var searchScope by mutableStateOf(SearchScope.ALL)
 /** MyGS Launcher: a filter or sort chosen in the Games row's tools; the Shelf fades its games out, applies it, then fades them in. */
 var filterAsk by mutableStateOf<FilterAsk?>(null)
 /** MyGS Launcher: the Games row's tools are open; the row's title on Home slides with them. */
 val shelfTools=mutableStateOf(false)
 /** The bell, so the cards grow out of it ([noticesFrom], its bounds) and give focus back to it. */
 val bell=FocusRequester();var noticesFrom:androidx.compose.ui.geometry.Rect?=null
 /** The bell's cards are open over the screen (Select, the bell, or Back held on a question). */
 var noticesOpen by mutableStateOf(false)
 /** A question's toast is on screen, so Back held opens the notifications ([questionBack]). */
 var questionUp=false
 internal val questionBack=QuestionBack()
 var shortcutsOpen by mutableStateOf(false)
 val shortcutsScroll=androidx.compose.foundation.ScrollState(0)
 /** MyGS Launcher: how far the cards are in (0 to 1), read in the bar's layer alone; set by the cards while they are composed. */
 var noticesShade by mutableStateOf<()->Float>({0f})
 /** MyGS Launcher: the system search (X, or Search in the bar) is open over the screen. */
 var searchOpen by mutableStateOf(false)
 /** MyGS Launcher: a settings row the system search chose (category id, row key); Settings opens on it once. */
 var settingsTarget by mutableStateOf<Pair<String,String>?>(null)
 /**
  * MyGS Launcher: Home's focused row, which the page scrolls to. Home writes it as focus moves; a write from outside
  * (Up or B on the Games row, a search result, Settings › Home › Start on) moves focus to that row.
  */
 var homeRow by mutableStateOf(HomeRow.APPS)
 /** MyGS Launcher: Home's rows' scroll and focus memory. */
 val homeMemory=HomeMemory()
 /** MyGS Launcher: focuses the Games row's selected cover; set while the Shelf is composed. */
 var focusShelf by mutableStateOf<(() -> Boolean)?>(null)
 var startInteracted by mutableStateOf(false)
 /** The game selected on the Shelf, by title key. */
 var shelfKey:String?=null
 /**
  * MyGS Launcher: the game the system search chose last: a Shelf already open selects and focuses that cover. The game is
  * kept here, not in [shelfKey] alone: as the search closes, focus falls back to the old cover, which writes itself there.
  */
 var shelfPick by mutableStateOf<ShelfPick?>(null);private set
 /** Raised by [landAfterGame]: a Shelf already open selects [shelfKey] and focuses its buttons. */
 var landed by mutableStateOf(0);private set
 val downloadsList=androidx.compose.foundation.lazy.LazyListState()
 /** The game whose art fills the screen behind the launcher. */
 var backdrop by mutableStateOf<Game?>(null)
 /** [backdrop] once focus has rested on it ([SETTLE_MS]): its background and the Library's logo follow this one. */
 var settled by mutableStateOf<Game?>(null)
 /** MyGS Launcher: the shelf order and the picture still on screen while a new one decodes. */
 internal var backdropShelf by mutableStateOf(emptyList<Game>())
 internal var launcherBackground by mutableStateOf<Pair<Game,ImageBitmap>?>(null)
 /** The tabs' focus: Up from a page that knows its tab bar is above it goes to the active one directly. */
 val tabFocus=Tab.entries.associateWith{FocusRequester()}
 /** Focus is on the tab bar: a page opened by moving along the tabs must not take focus. */
 var inTabs=false
 /** Raised when the window gains focus: screens put focus back where it belongs. */
 var windowFocus by mutableStateOf(0)
 /** A screen with its own steps (a join request, an edit) answers Back first; true when it did. */
 var onBack:(()->Boolean)?=null
 /** A side panel is open over the screen: the screen's own items leave focus inside it. */
 var panelOpen=false;set(v){field=v;panelShown=v}
 /** [panelOpen] for drawing alone (a toast's hint), so its other readers do not recompose. */
 var panelShown by mutableStateOf(false);private set
 /** The player's seat that has focus, 0 to 3: LB and RB move that player and leave the tab alone. Null: none. */
 var seat:Int?=null
 /** Anything is open over the screen (a side panel, the search, the notifications): shortcuts and remembered focus wait. */
 val overlayOpen get()=panelOpen||searchOpen||noticesOpen||shortcutsOpen
 /** The Library's Search field is open: B closes it before any screen's [onBack] answers. */
 var closeSearch:(()->Unit)?=null
 fun goBack():Boolean{
  if(shortcutsOpen){shortcutsOpen=false;return true}
  return closeSearch?.let{it();true}?:(onBack?.invoke()==true||back())
 }
 fun go(r:Route,launcher:Boolean=BuildConfig.LAUNCHER){forward=true;show(stack+r,launcher)}
 fun home(t:Tab,launcher:Boolean=BuildConfig.LAUNCHER){
  val from=(stack.first() as? Route.Home)?.tab
  forward=tabPlace(t)>=(from?.let(::tabPlace)?:0);show(listOf(Route.Home(t)),launcher)
  if(launcher&&t==Tab.LIBRARY&&from!=Tab.LIBRARY)homeAgain()
 }
 /**
  * Shows [next]. MyGS Launcher keeps Home composed under the other pages ([KeptHome]), so leaving it drops what Home set
  * for itself: its Back hook (the next page sets its own); coming back to it, its remembered item
  * takes focus again ([windowFocus]), as a newly composed Home's did. MyGS TV composes Home again and is left as it was.
  */
 private fun show(next:List<Route>,launcher:Boolean){
  if(!launcher){stack=next;return}
  val home=Route.Home(Tab.LIBRARY)
  if(top==home&&next.last()!=home)onBack=null
  val again=top!=home&&next.last()==home
  stack=next
  if(again)windowFocus++
 }
 /**
  * MyGS Launcher: Home shown again from another tab (Back, the bar): its focus comes back to the Apps row's last app,
  * never to an input it was on before the bar, where A would switch the TV's input.
  */
 private fun homeAgain(){
  val m=homeMemory
  awayFromInput(focus[HOME_SCREEN],m.lastApp).let{if(it==null)focus.remove(HOME_SCREEN) else focus[HOME_SCREEN]=it}
  m.last=awayFromInput(m.last,m.lastApp)
  if(homeRow==HomeRow.INPUTS)homeRow=HomeRow.APPS
 }
 /**
  * MyGS Launcher: the bar's Home tab pressed while Home shows: focus goes to the Apps row's remembered app, else its
  * first app, never to the nearest tile below the bar (an input, where A would switch the TV's input).
  */
 fun focusHomeApp(){
  val app=homeMemory.lastApp
  if(app==null)focus.remove(HOME_SCREEN) else focus[HOME_SCREEN]=app
  homeMemory.last=app;inTabs=false;homeRow=HomeRow.APPS;windowFocus++
 }
 /** MyGS Launcher's Home button: back to Home, on the row it opens on. */
 fun goHome(row:HomeRow){
  forward=false;stack=listOf(Route.Home(Tab.LIBRARY));homeRow=row
  // A fresh Home: the first app, not the tile or tab focused before Settings, the screensaver or an app.
  focus.remove(HOME_SCREEN);inTabs=false;overlayFrom=null;homeReset=row==HomeRow.APPS;if(homeReset)homeMemory.reset();windowFocus++
 }
 fun reset(r:Route){forward=true;show(listOf(Route.Home(Tab.LIBRARY),r),BuildConfig.LAUNCHER)}
 /** MyGS Launcher: the system search chose the game [key]: Home's Games row on its cover. */
 fun pickGame(key:String){
  shelfKey=key;shelfPick=ShelfPick(key);home(Tab.LIBRARY);homeRow=HomeRow.GAMES
 }
 /**
  * After a game, or a home entry starting one: on the Shelf ([shelfKeys], the covers it shows) that game in the slot with
  * its first button focused once composed ([SHELF_LANDING]); its page in Grid. The Shelf never opens the game page: when
  * a filter hides the game, the first cover, with its ended note and launch question over the Shelf ([HiddenEnded]).
  */
 fun landAfterGame(key:String,shelfKeys:List<String>?){
  if(shelfKeys==null)return reset(Route.Game(key))
  val shown=key in shelfKeys
  shelfKey=if(shown)key else shelfKeys.firstOrNull()
  if(shown)focus["shelf"]=SHELF_LANDING else focus.remove("shelf")
  // MyGS Launcher: Home comes back on the Games row.
  homeRow=HomeRow.GAMES
  home(Tab.LIBRARY);landed++
 }
 /** False when there is nothing left to go back to (the app may close). The launcher is the TV's home screen: Back on Home stays there. */
 fun back(launcher:Boolean=BuildConfig.LAUNCHER):Boolean {
  if(stack.size>1){forward=false;show(stack.dropLast(1),launcher);return true}
  val t=(top as? Route.Home)?.tab
  if(t!=null&&t!=Tab.LIBRARY){forward=false;show(listOf(Route.Home(Tab.LIBRARY)),launcher);if(launcher)homeAgain();return true}
  return launcher
 }
}

/** Home's remembered tile [saved] as Home comes back from another tab: an input ("input:...") gives way to [lastApp]. */
internal fun awayFromInput(saved:String?,lastApp:String?)=if(saved?.startsWith("input:")==true)lastApp else saved

/**
 * Registers an item for focus memory on [screen]: it takes focus when the screen opens if it
 * was the last focused item there, or when nothing was remembered and it is [first].
 */
@Composable
fun Modifier.remembered(screen:String,item:String,first:Boolean=false,
 /** False while the item must not take focus on its own (MyGS Launcher: its Home row is not the focused one). */
 active:()->Boolean={true}):Modifier {
 val nav=LocalNav.current
 val requester=remember{FocusRequester()}
 val tvUi=LocalTvUi.current
 val has=remember{booleanArrayOf(false)}
 val hidden=LocalPageHidden.current
 val canTake=androidx.compose.runtime.rememberUpdatedState(active)
 val spot=remember{FocusSpot(requester){canTake.value()}}
 androidx.compose.runtime.DisposableEffect(screen,item){
  nav.present.getOrPut(screen){mutableSetOf()}.add(item)
  nav.spots.getOrPut(screen){HashMap()}[item]=spot
  onDispose{
   nav.present[screen]?.remove(item);nav.spots[screen]?.remove(item,spot)
   if(nav.lastFocused===requester)nav.lastFocused=null;if(nav.lastScreenFocused===requester)nav.lastScreenFocused=null
   // Leaving while focused, Compose drops focus and the next key lands on the bar: hand it to a neighbour instead.
   if(has[0])spot.bounds?.let{nav.lost=LostFocus(screen,it,android.os.SystemClock.uptimeMillis())}
  }
 }
 // windowFocus is read in the effect, not here: raising it recomposes none of the items that call this.
 LaunchedEffect(screen,item){androidx.compose.runtime.snapshotFlow{nav.windowFocus}.collectLatest{
  androidx.compose.runtime.withFrameNanos{}
  val saved=nav.focus[screen]?.takeIf{nav.present[screen]?.contains(it)==true}
  // On the tab bar by the user's own move: leave focus there. At start the window put it there.
  if(hidden()||leftOnBar(nav.inTabs,tvUi.lastMoveAt)||!(saved==item||(saved==null&&first)))return@collectLatest
  // The first frames can come before the window has focus: ask again until it lands.
  // The window gaining focus may also move focus once; keep it here for the first frames.
  val ui=tvUi
  val opened=android.os.SystemClock.uptimeMillis()
  repeat(60){if(!has[0]&&ui.lastMoveAt<opened&&!nav.overlayOpen&&!hidden()&&active())runCatching{requester.requestFocus()};kotlinx.coroutines.delay(50)}
 }}
 // Only the focused item measures where it is; the others keep their coordinates for when one is needed.
 return this.onPlaced{spot.coords=it;if(has[0])spot.bounds=it.boundsInRoot()}.focusRequester(requester).onFocusChanged{has[0]=it.isFocused;if(it.isFocused){spot.bounds=spot.coords?.takeIf{c->c.isAttached}?.boundsInRoot();nav.focus[screen]=item;nav.inTabs=screen=="tabs";nav.lastFocused=requester;if(screen!="tabs")nav.lastScreenFocused=requester}}
}
internal class FocusSpot(val requester:FocusRequester,val canTake:()->Boolean){
 var coords:androidx.compose.ui.layout.LayoutCoordinates?=null
 var bounds:androidx.compose.ui.geometry.Rect?=null
}
internal class LostFocus(val screen:String,val bounds:androidx.compose.ui.geometry.Rect,val at:Long)

/**
 * The item to focus after the focused one at [lost] left: the nearest in its row (or else its column, or else anywhere),
 * the one after it when two are as near, so removing an item moves to the next one and the last one to the one before.
 */
internal fun <T> neighbourAfterLoss(lost:androidx.compose.ui.geometry.Rect,spots:List<Pair<T,androidx.compose.ui.geometry.Rect>>):T?{
 val c=lost.center
 val row=spots.filter{kotlin.math.abs(it.second.center.y-c.y)<lost.height/2}
 val column=spots.filter{kotlin.math.abs(it.second.center.x-c.x)<lost.width/2}
 val pool=row.ifEmpty{column}.ifEmpty{spots}
 fun after(r:androidx.compose.ui.geometry.Rect)=r.center.x>c.x+0.5f||kotlin.math.abs(r.center.x-c.x)<=0.5f&&r.center.y>c.y
 // Steps of 8 px: tiles either side are as near even when their gaps differ by a pixel.
 return pool.minWithOrNull(compareBy<Pair<T,androidx.compose.ui.geometry.Rect>>{((it.second.center-c).getDistance()/8f).toInt()}.thenBy{if(after(it.second))0 else 1})?.first
}

/** Gives focus to a neighbour of a focused [remembered] item that left, unless the user has moved since or focus landed in the screen again. */
@Composable
private fun RefocusAfterLoss(nav:TvNav,ui:TvUi){
 LaunchedEffect(nav){androidx.compose.runtime.snapshotFlow{nav.lost}.collect{l->
  if(l==null)return@collect
  // Let the list settle first: the removed item gone, the rest in their new places.
  androidx.compose.runtime.withFrameNanos{};androidx.compose.runtime.withFrameNanos{}
  if(nav.lost===l)nav.lost=null
  if(ui.lastMoveAt>l.at||nav.lastScreenFocused!=null||nav.overlayOpen)return@collect
  val spots=nav.spots[l.screen]?.values.orEmpty().filter{it.coords?.isAttached==true&&it.canTake()}
  val next=neighbourAfterLoss(l.bounds,spots.map{it to it.coords!!.boundsInRoot()})
  runCatching{next?.requester?.requestFocus()}
 }}
}
val LocalNav=androidx.compose.runtime.staticCompositionLocalOf<TvNav>{error("no nav")}
/** True while the page around is kept composed but not shown ([KeptHome]): its items never take focus. */
val LocalPageHidden=androidx.compose.runtime.staticCompositionLocalOf<()->Boolean>{{false}}

/** Everything the screens use. Created by [TvActivity]. */
class TvApp internal constructor(
 val ui:TvUi,val nav:TvNav,val model:LibraryModel,makeArt:()->ArtCache,private val makePlayer:()->TvPlayer,group:GroupController,
 private val startGame:(Title,Game,String?)->Unit,val exit:()->Unit,val localPads:()->List<PadRef.Local>,
 val padMonitor:LocalPadMonitor,
 val homeLists:HomeLists?,
 internal val launcherReveal:LauncherReveal?=null,
 val startOn:String,
 /** Each game's own play overlay values over Settings' defaults: the cache of [hostValues]. */
 makeGames:()->GameStreamSettings,
 /** The hosts' copies of each game's own values for this TV. */
 makeHostValues:(GameStreamSettings)->HostGameValues,
 /** The questions that showed by themselves before this start, and where they are kept. */
 seenAsks:Collection<String> = emptyList(),
 keepAsks:(List<String>)->Unit={},
){
 var group by mutableStateOf(group);internal set
 var updates by mutableStateOf<ClientUpdates?>(null)
 private val artwork=lazy(makeArt)
 val art by artwork
 fun existingArt()=if(artwork.isInitialized())art else null
 internal val pageReads=PageReadCache()
 val games by lazy(makeGames)
 val hostValues by lazy{makeHostValues(games)}
 var snapshotReady by mutableStateOf(false)
 internal fun gamesKnown()=model.frozen||model.views.any{it.libraryKnown}
 var homePresented by mutableStateOf(false)
 private var playback by mutableStateOf<TvPlayer?>(null)
 val player:TvPlayer get()=playback?:makePlayer().also{player->
  player.closeOnHost={id,live->closeGame(id,live){why->if(why!=null){player.closeFailed(why);ui.cue(Cue.ERROR)}}}
  playback=player
 }
 fun existingPlayer()=playback
 var libraryShelf by mutableStateOf<ShelfResult?>(null);private set
 private fun shelfInput()=ShelfSnapshot(model.titles,model.views,libraryFilters,libraryQuery,model.playFirst)
 fun shelfReady()=!model.titlesPending&&libraryShelf?.input==shelfInput()
 suspend fun watchShelf(){
  androidx.compose.runtime.snapshotFlow{if(model.titlesPending)null else shelfInput()}.collectLatest{input->
   if(input==null||input==libraryShelf?.input)return@collectLatest
   val previous=libraryShelf?.tiles.orEmpty()
   val next=kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default){input.build(previous)}
   // Snapshot changes can precede the next flow emission.
   if(!model.titlesPending&&input==shelfInput())libraryShelf=next
  }
 }
 /** The playing game's values ([games]): the stream and the overlay read and change these; Settings' own between games. */
 var playSettings by mutableStateOf(ui.settings)
 /** A Microphone row was switched on: the activity asks for the permission. */
 var askMicrophone:()->Unit={}
 /** [title]'s values for its copy [game]: the playing game's own view while it plays, else a fresh view whose changes go to [game]'s host. */
 fun valuesFor(title:Title,game:Game):ClientSettings=
  if((player.phase as? Phase.Playing)?.title?.key==title.key)playSettings else games.forGame(title,game)
 fun play(title:Title,game:Game,launchAction:String?=null){model.seen(title,BuildConfig.LAUNCHER);start(title,game,launchAction)}
 /** A new start of a game whose extension may ask: its host is asked first, and Play goes on whatever comes of it. */
 fun start(title:Title,game:Game,launchAction:String?=null){
  if(asksFirst(game,launchAction)&&existingPlayer()?.active!=true&&model.online(game.hostId))asks.beforePlay(game.hostId,game.id){startLate(title,game,launchAction)}
  // The owner chose this one: a Play that still waits for its question is dropped.
  else{asks.leave();startGame(title,game,launchAction)}
 }
 private fun startLate(title:Title,game:Game,launchAction:String?=null)=unlessPlaying({existingPlayer()?.active==true}){startGame(title,game,launchAction)}
 /** What the hosts whose game page is open run now, by host id ([pollRoster]): the page's Now playing. */
 var rosters by androidx.compose.runtime.mutableStateOf(mapOf<String,Roster>());private set
 /** Asks [hostId] for its running game, on the model's threads. */
 fun pollRoster(hostId:String)=model.submit{
  val r=model.feature(hostId,"GET","/mygs/v1/controller-session")?.takeIf{it.status==200}?.let{parseRoster(org.json.JSONObject(String(it.body)))}
  ui.post{rosters=if(r==null)rosters-hostId else rosters+(hostId to r)}
 }
 /** Close game on the game page: the game running on [hostId], whichever device shows it, over [live] when this one plays it; [done] gets null or why not. */
 fun closeGame(hostId:String,live:CloseWay?=null,done:(String?)->Unit){
  val h=model.host(hostId)?:return closeUnpaired(live,done)
  // Shown as closed at once; the host's answer can take as long as its cloud saves.
  val game=model.views.firstOrNull{it.host.id==hostId}?.games?.firstOrNull{it.isPlaying}?.name.orEmpty()
  model.closed(hostId);rosters=rosters-hostId
  mygsCloseGame(h,game,live){why->if(why!=null)model.closeFailed(hostId) else model.refresh();done(why);pollRoster(hostId)}
 }
 /** Swap players [a] and [b] of the game running on [hostId], as of its last roster; [done] gets null or why not. */
 fun swapPlayers(hostId:String,a:Int,b:Int,done:(String?)->Unit){
  val h=model.host(hostId)?:return done("The host is no longer paired")
  val r=rosters[hostId]?:return done("The game is no longer running")
  mygsSwapPlayers(h,r,a,b){done(it);pollRoster(hostId)}
 }

 private fun onlineHosts()=model.views.filter{it.status==HostStatus.ONLINE}.map{it.host.id to it.host.name}
 /** The hosts' open questions, read through [call]: an answer's message goes under the bell, and Play again when the host says so. */
 internal fun askCenter(call:PageFeature,seen:Collection<String> = emptyList(),keepSeen:(List<String>)->Unit={})=
  AskCenter(call,::onlineHosts,model::submit,ui.post,{existingPlayer()?.active==true},seen,keepSeen,{a,d->
   d.message?.let{model.notify?.invoke(a.hostId,"ask:${a.ask.id}",it)}
   if(d.play)copyOf(model.titles,a)?.let{(title,game)->startLate(title,game)}
  },{ui.cue(Cue.ERROR)},{ms,run->android.os.Handler(android.os.Looper.getMainLooper()).postDelayed(run,ms)})
 /** The questions and the group's join request. Set again only by the debug preview, as [group]. */
 var asks by mutableStateOf(askCenter(model::pageFeature,seenAsks,keepAsks));internal set
 /** The hosts' other notifications, and when both are read. */
 val hostNotices=HostNotices(model::pageFeature,::onlineHosts,model::submit,ui.post){asks.refresh(it)}
 val askReads get()=AskReads(asks,hostNotices){existingPlayer()?.active==true}
 /** When the join request came (unix ms): the bell's dot goes by it. */
 var joinSince by mutableStateOf(0L)

 /** What this TV can decode, published after the worker finishes the MediaCodecList query. */
 var support by mutableStateOf<DecodeSupport?>(null)
}

internal fun shoulderHome(route:Route,overlay:Boolean)=(route as? Route.Home).takeUnless{overlay}

@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
fun TvRoot(app:TvApp){
 val density=LocalDensity.current
 val scroll=remember(density){MinimalScroll(28f*density.density)}
 CompositionLocalProvider(
  LocalTvUi provides app.ui,LocalNav provides app.nav,LocalControls provides remember(app){tvControls(app.ui,app.nav)},
  LocalPageRow provides { l, m, i, c, o, t -> PanelRow(l, m, ink = i, cue = c, onClick = o, trailing = t) },
  androidx.compose.foundation.gestures.LocalBringIntoViewSpec provides scroll,
 ){
  val nav=app.nav
  if(app.existingPlayer()?.active==true){PlayerScreen(app);return@CompositionLocalProvider}
  RefocusAfterLoss(nav,app.ui)
  QuestionWindows(app)
  BackHandler{if(!nav.questionBack.systemBack())return@BackHandler;app.ui.cue(Cue.BACK);if(!nav.goBack())app.exit()}
  // Set by B's own KeyDown here: the release of a B held in the game as the stream ended is no Back (as tvFocus does for A).
  val bDown=remember(nav.shortcutsOpen){booleanArrayOf(false)}
  // No background here: the backdrop lays the ground ([Backdrop]).
  Box(Modifier.fillMaxSize().onPreviewKeyEvent{e->
   val down=e.type==KeyEventType.KeyDown
   when(e.key){
    Key.DirectionUp,Key.DirectionDown,Key.DirectionLeft,Key.DirectionRight->{if(down)app.ui.moved() else if(e.type==KeyEventType.KeyUp)app.ui.released();false}
    // The controller under test never gets here: the activity reads it, and swallows the rest of the hold that ends the test.
    Key.ButtonB->{
     if(down){if(e.nativeKeyEvent.repeatCount==0)bDown[0]=true}
     else if(bDown[0]){bDown[0]=false;app.ui.cue(Cue.BACK);if(!nav.goBack())app.exit()}
     true
    }
    Key.ButtonX->{
     if(!BuildConfig.LAUNCHER||nav.overlayOpen||!xSearches(nav.top,nav.homeRow))false
     else{if(down&&e.nativeKeyEvent.repeatCount==0){app.ui.cue(Cue.CONFIRM);nav.openBarSearch()};true}
    }
    Key.ButtonStart->{
     if(!BuildConfig.LAUNCHER||nav.top !is Route.Home||nav.overlayOpen)false
     else{if(down&&e.nativeKeyEvent.repeatCount==0){app.ui.cue(Cue.PAGE);nav.home(Tab.SETTINGS)};true}
    }
    Key.ButtonSelect->{
     if(down||e.nativeKeyEvent.isCanceled||!selectOpensList(nav.top is Route.Home,nav.questionUp,nav.overlayOpen))false
     else{app.ui.cue(Cue.CONFIRM);nav.noticesOpen=true;true}
    }
    Key.ButtonL1,Key.ButtonR1->{
     val home=shoulderHome(nav.top,nav.overlayOpen||nav.layer!=null||nav.seat!=null)
     // Open panels and a player's seat receive the shoulder buttons themselves.
     if(home==null)false else {if(down){val d=if(e.key==Key.ButtonR1)1 else -1;val next=nextTab(home.tab,d);if(next!=null){app.ui.cue(Cue.PAGE);nav.home(next)}};true}
    }
    else->false
   }
  }){
   if(!BuildConfig.LAUNCHER)Settle(nav)
   // Closed, the search and notifications give focus back to the item they were opened from (X, Select,
   // the bell, a cover), or the item whose row tool or the bar tool opened it, unless a result moved on or Home was pressed
   // ([TvNav.goHome]). Left alone, focus would fall to the first tab.
   OverlayFocusReturn(nav)
   // Home menus frost their existing layers. Notifications and Shortcuts use a one-time copy.
   val window=(androidx.compose.ui.platform.LocalContext.current as android.app.Activity).window
   val effects=app.launcherReveal?.effectStrength?:LocalStartEffects.current
   val frost=remember(window,effects){Frost(window,effects)}
   val homeFrost=if(BuildConfig.LAUNCHER)rememberHomeFrost(effects) else null
   // The window's own background lies fully under the opaque backdrop: one full-screen fill a frame saved. Put back for
   // the player, whose video may leave parts of the window to it.
   androidx.compose.runtime.DisposableEffect(window){val bg=window.decorView.background;window.setBackgroundDrawable(null);onDispose{window.setBackgroundDrawable(bg)}}
   val notices=rememberNotices(app)
   androidx.compose.runtime.CompositionLocalProvider(LocalFrost provides frost,LocalHomeFrost provides homeFrost,
    LocalNotices provides notices,LocalStartEffects provides effects){
   Box(Modifier.fillMaxSize()){
   Box(Modifier.fillMaxSize().then(if(nav.shortcutsOpen)Modifier.clearAndSetSemantics{} else Modifier)){
   if(homeFrost==null)Backdrop(app)
   else Box(Modifier.fillMaxSize().then(homeFrost.run{Modifier.backdropFrost()})){Backdrop(app)}
   // The Shelf shows the logo with the game's buttons. The Grid's sits under the bar, clear of Filter and Search.
   if(nav.top==Route.Home(Tab.LIBRARY)&&!BuildConfig.LAUNCHER&&app.ui.settings.libraryLayout!="shelf")TitleArt(app,nav.settled,Modifier.align(Alignment.TopEnd).padding(top=Tv.SafeY+52.dp,end=Tv.SafeX).fillMaxWidth(0.36f).height(56.dp),Alignment.TopCenter)
   Column(Modifier.fillMaxSize().padding(start=Tv.SafeX,end=Tv.SafeX,top=Tv.SafeY)){
    val top=nav.top
    if(top is Route.Home)TopBar(app,top.tab,app.launcherReveal?.let{start->
     Modifier.nearEdges().graphicsLayer{alpha=start.bar.value}
    }?:if(BuildConfig.LAUNCHER)Modifier.nearEdges() else Modifier)
    Box(Modifier.weight(1f).fillMaxWidth()){
     // The motion of the change under way: each page reads it as it enters or leaves.
     val motion=remember{arrayOf(PageMotion(0,0))};val was=remember{arrayOf(top)}
     if(was[0]!=top){motion[0]=pageMotion(was[0],top,nav.forward,app.ui.reduced);was[0]=top}
     if(BuildConfig.LAUNCHER)KeptHome(app,top==Route.Home(Tab.LIBRARY)){motion[0]}
     // No size transform: its clip would cut the focused item's lift and shadow during the change.
     AnimatedContent(top,transitionSpec={(EnterTransition.None togetherWith ExitTransition.None).using(null)},label="screen"){r->
      // MyGS Launcher: a page sliding away takes no focus when Home asks for it again ([TvNav.show] raises windowFocus).
      val leaving=remember(r){{nav.top!=r}}
      CompositionLocalProvider(LocalPageHidden provides if(BuildConfig.LAUNCHER)leaving else LocalPageHidden.current){
      Box(Modifier.pageMotion(this,{motion[0]},Motion.Easing)){
      when(r){
       is Route.Home->when(r.tab){
        // MyGS Launcher: Home is [KeptHome]; this page only holds its place in the change.
        Tab.LIBRARY->if(BuildConfig.LAUNCHER)Spacer(Modifier.fillMaxSize()) else LibraryScreen(app)
        Tab.DOWNLOADS->JobsScreen(app)
        Tab.DEVICES->DevicesScreen(app)
        Tab.CONTROLLERS->ControllersTab(app)
        Tab.SETTINGS->SettingsScreen(app)
       }
       is Route.Game->GameScreen(app,r.key)
       is Route.Device->DeviceScreen(app,r.hostId)
       is Route.PadTest->PadTestScreen(app,r.pad)
      }
      }
      }
     }
    }
   }
   }
   // MyGS Launcher's search and anchored menus, and both flavors' notifications, draw over the top bar and Home.
   if(BuildConfig.LAUNCHER&&nav.searchOpen)SystemSearch(app)
   NoticeLayer(app)
   val underBell=Modifier.align(Alignment.TopEnd).padding(top=Tv.SafeY-BAR_TOP_CUT+BAR_H+4.dp,end=Tv.SafeX-BAR_SIDE_CUT)
   NoticeBanner(app,underBell)
   QuestionToast(app,underBell)
   nav.layer?.invoke()
   }
   if(nav.shortcutsOpen)ShortcutsOverlay(app)
   }
  }
 }
}

/** Gives focus back as an overlay closes ([TvRoot]); its own scope, so an overlay opening or closing recomposes nothing above. */
@Composable
private fun OverlayFocusReturn(nav:TvNav){
 val opened=remember{arrayOfNulls<Any>(1)}
 val over=nav.searchOpen||nav.noticesOpen
 LaunchedEffect(over){
  val at=Triple(nav.top,nav.homeRow,nav.shelfKey)
  if(over){opened[0]=at;nav.overlayFrom=nav.lastFocused}
  else{val r=nav.overlayFrom;nav.overlayFrom=null;if(r!=null&&opened[0]==at)runCatching{r.requestFocus()}}
 }
}

/** Whether X opens the Launcher's search on this page. */
internal fun xSearches(top:Route,homeRow:HomeRow)=top is Route.Home&&(top.tab!=Tab.LIBRARY||homeRow!=HomeRow.GAMES)

/** How [to] replaces [from]: peer pages slide in their navigation direction; a deeper page grows in from where it opened and shrinks back on Back. */
internal fun pageMotion(from:Route,to:Route,forward:Boolean,reduced:Boolean):PageMotion {
 if(reduced)return PageMotion(Motion.MICRO,Motion.MICRO)
 if(from is Route.Home&&to is Route.Home){
  val dir=if(tabPlace(to.tab)>=tabPlace(from.tab))1f else -1f
  return PageMotion(Motion.PEER,Motion.MICRO,Motion.PEER,enterShift=dir/6,exitShift=-dir/6)
 }
 val deeper=to.depth()>from.depth()||(forward&&to.depth()==from.depth())
 return if(deeper)PageMotion(Motion.DRILL,Motion.MICRO,Motion.DRILL,enterScale=0.94f,exitScale=1.04f)
 else PageMotion(Motion.DRILL,Motion.MICRO,Motion.DRILL,enterScale=1.04f,exitScale=0.94f)
}

/**
 * MyGS Launcher's Home, composed and laid out once and kept while another page shows: coming back to it lays out and
 * records nothing again (round 2 on the TV: 430 to 640 ms frames). Hidden, it lies far off screen at alpha 0, so it
 * draws nothing, takes no touch and refuses focus ([LocalPageHidden] keeps its remembered items from taking focus). It plays
 * the page change's motion ([pageMotion]) itself, in one alpha-multiplying layer.
 */
@Composable
private fun KeptHome(app:TvApp,shown:Boolean,motion:()->PageMotion){
 val fade=remember{androidx.compose.animation.core.Animatable(if(shown)1f else 0f)}
 // 0 at rest; 1 at the move's far end: the scale and the sideways shift (a share of the width) in [far].
 val move=remember{androidx.compose.animation.core.Animatable(0f)}
 val far=remember{floatArrayOf(1f,0f)}
 val first=remember{booleanArrayOf(true)}
 // Focus left inside a hidden Home (LB or RB from a tile) is let go, as Home's disposal did: the new page takes it.
 val holds=remember{booleanArrayOf(false)}
 val focusManager=androidx.compose.ui.platform.LocalFocusManager.current
 LaunchedEffect(shown){
  if(first[0]){first[0]=false;return@LaunchedEffect}
  if(!shown&&holds[0])focusManager.clearFocus(force=true)
  val m=motion()
  val easing=Motion.Easing
  if(shown){far[0]=m.enterScale;far[1]=m.enterShift;move.snapTo(1f)} else {far[0]=m.exitScale;far[1]=m.exitShift;move.snapTo(0f)}
  launch{fade.animateTo(if(shown)1f else 0f,androidx.compose.animation.core.tween(if(shown)m.fadeIn else m.fadeOut,easing=easing))}
  move.animateTo(if(shown)0f else 1f,androidx.compose.animation.core.tween(m.move,easing=easing))
 }
 val now=androidx.compose.runtime.rememberUpdatedState(shown)
 val placed=remember{androidx.compose.runtime.derivedStateOf{keptHomePlaced(now.value,fade.value)}}
 CompositionLocalProvider(LocalPageHidden provides remember{{!now.value}},LocalLightsStill provides !placed.value){
  Box(Modifier.fillMaxSize().layout{m,c->val p=m.measure(c);layout(p.width,p.height){
   // Hidden, it is placed far off screen, not left unplaced: Compose releases an unplaced node's layers, so showing it
   // again recorded every one anew (round 3: one 324 ms frame). Off both axes, so no focus beam from the page reaches it.
   val away=keptHomeAway(placed.value);p.place(p.width*away,p.height*away)}}.graphicsLayer{
   alpha=fade.value;val k=move.value
   scaleX=1f+(far[0]-1f)*k;scaleY=scaleX;translationX=far[1]*k*size.width
   compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha
  }.onFocusChanged{holds[0]=it.hasFocus}
   // A request in code (the rows' refocus after touch, the Shelf's) would focus an item of a hidden Home: refused here.
   .focusProperties{onEnter={if(!now.value)cancelFocusChange()}}.focusGroup()){LibraryScreen(app)}
 }
}
/** Kept Home is placed on screen while it shows or still fades out. */
internal fun keptHomePlaced(shown:Boolean,fade:Float)=shown||fade>0f
/** How many of its own sizes kept Home is moved right and down: none on screen, far off it while hidden. */
internal fun keptHomeAway(onScreen:Boolean)=if(onScreen)0 else 4

/** How long focus rests before the details follow, and before MyGS TV loads its art. */
const val SETTLE_MS=220L
/** Sets [TvNav.settled] once [TvNav.backdrop] has rested; read here alone, so a focus move recomposes nothing else. */
@Composable
private fun Settle(nav:TvNav){
 val game=nav.backdrop
 LaunchedEffect(game){kotlinx.coroutines.delay(SETTLE_MS);nav.settled=game}
}

/** MyGS TV crossfades the settled art. The Launcher swaps games inside one layer over Home's fixed gradient. */
@Composable
private fun Backdrop(app:TvApp){
 val nav=app.nav
 val down=remember{Brush.verticalGradient(SCRIM_DOWN.map{Tv.Background.copy(alpha=it)})}
 val side=remember{Brush.horizontalGradient(listOf(Tv.Background.copy(alpha=SCRIM_SIDE),Color.Transparent))}
 if(!BuildConfig.LAUNCHER){
  val art=rememberArt(app.art,nav.settled,ArtKind.BACKGROUND,BACKDROP_PX,app.ui.post)
  FadingBackdrop(art,BACKDROP_ALPHA,Motion.drill(),ground=Tv.Background){drawRect(down);drawRect(side)}
  return
 }
 val start=app.launcherReveal
 val gradient=if(start==null)rememberHomeGradient() else start.gradient
 val arrived=androidx.compose.animation.core.animateFloatAsState(if(gradient!=null)1f else 0f,Motion.drill(),label="gradient")
 val onGradient=gradientBackdrop(nav.top,nav.homeRow)
 val selected=nav.backdrop
 val game=selected.takeUnless{onGradient}
 val shelf=nav.backdropShelf
 // Off the Games row the selected game decodes too, so entering the row shows its picture at once.
 val nearby=remember(shelf,selected,game){backdropNeighbours(shelf,selected).let{if(game==null)listOfNotNull(selected)+it else it}}
 val cache=app.art
 DisposableEffect(cache){
  onDispose{nav.launcherBackground=null;cache.retainBackgrounds(null,BACKDROP_PX)}
 }
 DisposableEffect(cache,selected,nearby){
  cache.retainBackgrounds(listOfNotNull(selected)+nearby,BACKDROP_PX)
  onDispose{}
 }
 val frame=rememberArtFrame(cache,game,ArtKind.BACKGROUND,BACKDROP_PX,app.ui.post,cancelOnDispose=true)
 PreloadNearby(cache,nearby,ArtKind.BACKGROUND,BACKDROP_PX,app.ui.post)
 val previous=nav.launcherBackground
 val ready=if(game!=null)frame.image?.let{game to it} else null
 val art=backdropWhilePending(previous,ready,frame.pending)
 SideEffect{if(ready!=null)nav.launcherBackground=ready}
 LaunchedEffect(frame.image){if(frame.image!=null)start?.artArrived()}
 // These alphas only affect how the existing layers are drawn.
 val shown=androidx.compose.animation.core.animateFloatAsState(if(onGradient||art==null)0f else 1f,Motion.drill(),label="art")
 LaunchedEffect(onGradient,art){
  if(!onGradient&&art==null){snapshotFlow{shown.value}.first{it<=0f};nav.launcherBackground=null}
 }
 val strength=androidx.compose.animation.core.animateFloatAsState(if(calmBackdrop(nav.top))CALM_ALPHA else 1f,Motion.drill(),label="calm")
 // A soft dark band behind the top bar, so its text stays readable on light art.
 val band=with(LocalDensity.current){BAR_BAND.toPx()}
 val bar=remember(band){Brush.verticalGradient(0f to Color.Black.copy(alpha=BAR_SCRIM),1f to Color.Transparent,endY=band)}
 // The gradient: one opaque picture, drawn straight in its own node. Calmed (Settings), it is drawn faded on the opaque
 // ground, which needs no offscreen layer: the result is the same without the extra full-screen pass and buffer.
 Spacer(Modifier.fillMaxSize().graphicsLayer{}.drawBehind{
  // Under the opaque art layer at full: nothing of it shows.
  if(shown.value>=1f)return@drawBehind
  val s=strength.value
  val a=if(start?.cold==true)start.bar.value else arrived.value
  if(gradient==null||s<1f||a<1f)drawRect(Color(HOME_GROUND))
  if(gradient!=null)drawImage(gradient,dstSize=androidx.compose.ui.unit.IntSize(size.width.roundToInt(),size.height.roundToInt()),alpha=s*a,filterQuality=androidx.compose.ui.graphics.FilterQuality.Low)
  drawRect(bar,size=size.copy(height=band),alpha=GRADIENT_BAR*a)
 })
 // During a fade to the gradient, keep drawing the last picture until the layer is hidden.
 CachedBackdrop((art?:previous)?.second,BACKDROP_ALPHA,ground=Tv.Background,layerAlpha={shown.value}){
  drawRect(down);drawRect(side);drawRect(bar,size=size.copy(height=band))
 }
}
internal fun <T> backdropWhilePending(previous:T?,ready:T?,pending:Boolean):T? =
 ready?:previous.takeIf{pending}

internal fun backdropNeighbours(games:List<Game>,game:Game?):List<Game>{
 if(game==null)return emptyList()
 val i=games.indexOfFirst{it.hostId==game.hostId&&it.id==game.id}
 return if(i<0)emptyList() else listOfNotNull(games.getOrNull(i+1),games.getOrNull(i-1))
}
/** MyGS Launcher: the bar's band on the gradient, which is dark enough on its own. */
internal const val GRADIENT_BAR=0.4f
/** The background's strength, and its scrims' (top, middle and bottom; at the left edge), all in [Tv.Background]. */
internal const val BACKDROP_ALPHA=0.8f
/** MyGS Launcher: Settings shows Home's background this strong, so its flat rows read on a calm ground. */
internal const val CALM_ALPHA=0.6f
/** MyGS Launcher: Settings, a page of rows ([CALM_ALPHA]). */
internal fun calmBackdrop(top:Route)=top==Route.Home(Tab.SETTINGS)
/** MyGS Launcher: Home's fixed background everywhere but the Games row and a game's own page, which show the game's art. */
internal fun gradientBackdrop(top:Route,row:HomeRow)=when(top){
 is Route.Home->!(top.tab==Tab.LIBRARY&&row==HomeRow.GAMES)
 is Route.Game->false
 else->true
}
internal val SCRIM_DOWN=floatArrayOf(0.2f,0.55f,0.95f)
internal const val SCRIM_SIDE=0.7f
/** MyGS Launcher: the band behind the top bar, darkest at the screen's top. */
internal val BAR_BAND=150.dp
internal const val BAR_SCRIM=0.55f
/** MyGS TV decodes at half width. The Launcher decodes at the screen's full 1920 px width. */
val BACKDROP_PX=if(BuildConfig.LAUNCHER)1920 else 960

/**
 * MyGS Launcher: the bar sits [BAR_TOP_CUT] and [BAR_SIDE_CUT] nearer the screen's top and sides than the page's safe
 * margins (half of them); the page under it moves up by as much, so it keeps its gap under the bar.
 */
internal val BAR_TOP_CUT=if(BuildConfig.LAUNCHER)Tv.SafeY/2 else 0.dp
internal val BAR_SIDE_CUT=if(BuildConfig.LAUNCHER)Tv.SafeX/2 else 0.dp
private fun Modifier.nearEdges()=layout{m,c->
 val sx=BAR_SIDE_CUT.roundToPx();val sy=BAR_TOP_CUT.roundToPx()
 val p=m.measure(c.copy(minWidth=c.minWidth+2*sx,maxWidth=if(c.hasBoundedWidth)c.maxWidth+2*sx else c.maxWidth))
 layout((p.width-2*sx).coerceAtLeast(0),(p.height-sy).coerceAtLeast(0)){p.place(-sx,-sy)}
}

@Composable
private fun TopBar(app:TvApp,active:Tab,modifier:Modifier=Modifier){
 val density=LocalDensity.current
 val focusManager=androidx.compose.ui.platform.LocalFocusManager.current
 val places=remember{mutableStateMapOf<Tab,Pair<Float,Float>>()}
 val place=places[active]
 val x by animateDpAsState(with(density){(place?.first?:0f).toDp()},Motion.peer(),label="tabx")
 val w by animateDpAsState(with(density){(place?.second?:0f).toDp()},Motion.peer(),label="tabw")
 // MyGS Launcher: each tab's focus progress, so the underline grows with the focused active tab's label; the tabs' height.
 val lifts=remember{HashMap<Tab,androidx.compose.animation.core.Animatable<Float,androidx.compose.animation.core.AnimationVector1D>>()}
 var tabH by remember{androidx.compose.runtime.mutableFloatStateOf(0f)}
 val tabScale=if(app.ui.reduced)1f else focusScale(FocusLook.PLAIN,TAB_GROW,true)
 val rtl=androidx.compose.ui.platform.LocalLayoutDirection.current==androidx.compose.ui.unit.LayoutDirection.Rtl
 // MyGS Launcher: the cards are a page of their own: the bar fades out under them, so their heading has a clean top. It
 // follows the cards' own slide, read only in its layer: it never recomposes for them and is back as they fade out.
 val nav=app.nav
 val pending=app.group.status?.incoming?.size?:0
 // A dot by Downloads while a newer version of the app is there, in MyGS Launcher also while a job runs or waits.
 // Derived: a job's progress replaces the views every few seconds, and only the dot matters here.
 val downloads by remember(app){androidx.compose.runtime.derivedStateOf{app.updates?.row()!=null||BuildConfig.LAUNCHER&&downloadsActive(app.model.views.flatMap{it.jobs})}}
 val tabFocus=app.nav.tabFocus
 // Focus is on the tools: the Library's Search, whose A opened the Library, or the bell.
 val onTools=remember{booleanArrayOf(false)}
 // Back or LB/RB changed the page while focus was on the tabs: focus follows the active tab.
 LaunchedEffect(active){if(app.nav.inTabs&&!onTools[0])runCatching{tabFocus.getValue(active).requestFocus()}}
 // Up from a page lands on the active tab, never on the tab or tool that happens to be nearest.
 // MyGS Launcher: the bar is one cached layer (its text shadows and shaded icons), drawn again only when the bar itself
 // changes: a focus move on the page below shows it as one quad. The layer clips: it runs [BAR_SPILL] below the bar so
 // the date's shadow is not cut, and [Tv.SafeX] past its sides for the LB hint
 // hung before the first tab. The bar still takes only its own room.
 val cached=if(BuildConfig.LAUNCHER)Modifier.layout{m,c->
  val sx=Tv.SafeX.roundToPx();val sy=BAR_SPILL.roundToPx();val p=m.measure(spilled(c,sx,sy))
  layout((p.width-2*sx).coerceAtLeast(0),(p.height-sy).coerceAtLeast(0)){p.place(-sx,0)}
 }.then(LocalHomeFrost.current?.run{Modifier.aroundMenu(outset=16.dp)}?:Modifier)
  .graphicsLayer{alpha=1f-nav.noticesShade();compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.Offscreen}
  .padding(start=Tv.SafeX,end=Tv.SafeX,bottom=BAR_SPILL)
 else Modifier
 Row(modifier.fillMaxWidth().then(cached).height(BAR_H)
  // MyGS Launcher: Down from the bar goes back to the item the screen last had, not to whatever sits beneath.
  .onPreviewKeyEvent{e->
   val r=app.nav.lastScreenFocused
   if(!BuildConfig.LAUNCHER||e.key!=Key.DirectionDown||e.type!=KeyEventType.KeyDown||r==null)false
   else runCatching{r.requestFocus()}.getOrDefault(false)
  }.focusProperties{onEnter={if(requestedFocusDirection==androidx.compose.ui.focus.FocusDirection.Up)runCatching{tabFocus.getValue(active).requestFocus()}}}.focusGroup(),
  verticalAlignment=Alignment.CenterVertically){
  val launcher=BuildConfig.LAUNCHER
  // MyGS TV keeps its capsule tabs; the launcher's tabs show no fill, so only its token radius matters.
  val tabRadius=Tv.ControlRadius
  // The launcher's bar starts with its tabs, the first icon on the content's start; the logo is in Settings › About.
  if(!launcher){MygsLogo(44.dp);Spacer(Modifier.width(28.dp))}
  else Spacer(Modifier.width(Tv.ContentStart-Tv.SafeX-TAB_PAD))
  Box{
   // LB hangs before the first tab and takes no room, so the tabs never move.
   // Tight to the tab: the bar's start margin is half the safe margin (BAR_SIDE_CUT), and the hint must stay on screen.
   if(launcher)PadHint(PadKey.LB,app.ui,Modifier.align(Alignment.CenterStart).before(1.dp),show=nextTab(active,-1)!=null)
   // Left from Filter lands on the active tab too: the nearest tab would open its page.
   // MyGS Launcher: Left from the tools on the right lands on the nearest tab, the last one.
   Row(Modifier.focusProperties{onEnter={if(!(launcher&&requestedFocusDirection==androidx.compose.ui.focus.FocusDirection.Left))runCatching{tabFocus.getValue(active).requestFocus()}}}.focusGroup(),horizontalArrangement=Arrangement.spacedBy(6.dp)){
    barTabs().forEachIndexed{i,t->
     val selected=t==active
     val lift=rememberFocusProgress();lifts[t]=lift
     // MyGS Launcher: a highlighted tab looks like the active one, white and lifted by a shadow; only the active one has the bar under it.
     var tabFocused by remember{mutableStateOf(false)}
     val lit=selected||(launcher&&tabFocused)
     // MyGS Launcher: every bar label is lifted by a shadow, so it reads on a light wallpaper too.
     // MyGS Launcher: the active tab sits on a soft frosted pill in white semibold and the other
     // tabs dim; a highlighted tab only grows, white, as before.
     val pill=if(launcher&&selected)Color.White.copy(alpha=TAB_PILL) else Color.Transparent
     val ink=if(lit)Tv.Foreground else if(launcher)BarInk.copy(alpha=TAB_REST) else Tv.Muted
     Row(Modifier.onGloballyPositioned{c->places[t]=c.positionInParent().x to c.size.width.toFloat();tabH=c.size.height.toFloat()}
      // The first tab grows from its start edge, so its icon never passes the content start.
      .then(if(launcher&&i==0)Modifier.graphicsLayer{translationX=startHold(tabScale,lift.value,size.width,rtl)} else Modifier)
      .focusRequester(tabFocus.getValue(t)).onFocusChanged{tabFocused=it.isFocused;if(it.isFocused){app.nav.inTabs=true;app.nav.lastFocused=tabFocus.getValue(t)}}
      .tvFocus(onClick={
       // The launcher: moving along the tabs only highlights them, A opens one.
       if(launcher&&app.nav.top!=Route.Home(t)){app.ui.cue(Cue.PAGE);app.nav.home(t)}
       else if(launcher&&t==Tab.LIBRARY)app.nav.focusHomeApp()
       else focusManager.moveFocus(androidx.compose.ui.focus.FocusDirection.Down)
      },radius=tabRadius,grow=TAB_GROW,ring=false,progress=lift,onFocused={if(!launcher&&app.nav.top!=Route.Home(t)){app.ui.cue(Cue.PAGE);app.nav.home(t)}},cue=Cue.NAVIGATE,plain=launcher)
      .clip(RoundedCornerShape(tabRadius)).background(pill).padding(horizontal=TAB_PAD,vertical=8.dp),
      verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
      // MyGS Launcher: the bar's soft halo under each tab icon, inside the bar's cached layer.
      if(launcher)Box(Modifier.barHalo()){GlyphIcon(t.glyph(),18.dp,ink)} else GlyphIcon(t.glyph(),18.dp,ink)
      // Downloads' dot is drawn at the top end of the word, right by its last letter: it takes no room, so no tab moves.
      StartupText(t.label(),Tv.Row.copy(color=ink,fontWeight=if(launcher&&selected)androidx.compose.ui.text.font.FontWeight.SemiBold else null),if(launcher)TextLift else null,if(t==Tab.DOWNLOADS&&downloads)Modifier.endDot(Tv.Accent) else Modifier)
      if(t==Tab.DEVICES&&pending>0)Txt(pending.toString(),Tv.Caption.copy(color=Tv.Accent))
     }
    }
   }
   // The travelling indicator under the active tab.
   // MyGS Launcher: it grows and moves with the active tab's label while that tab is focused, so the label never overhangs it.
   if(place!=null&&!launcher)Box(Modifier.align(androidx.compose.ui.AbsoluteAlignment.TopLeft).absoluteOffset(x=x+TAB_PAD,y=UNDERLINE_Y).width((w-TAB_PAD*2).coerceAtLeast(0.dp)).height(UNDERLINE_H)
    .graphicsLayer{
     val v=lifts[active]?.value?:0f
     if(v>0f){
      val s=1f+(tabScale-1f)*v;scaleX=s
      translationY=(s-1f)*((UNDERLINE_Y+UNDERLINE_H/2).toPx()-tabH/2f)
      if(barTabs().firstOrNull()==active)translationX=startHold(tabScale,v,place.second,rtl)
     }
    }.clip(androidx.compose.foundation.shape.CircleShape).background(Tv.Accent))
  }
  if(launcher){Spacer(Modifier.width(4.dp));PadHint(PadKey.RB,app.ui,show=nextTab(active,1)!=null)}
  Spacer(Modifier.weight(1f))
  if(!launcher)Row(Modifier.onFocusChanged{onTools[0]=it.hasFocus},horizontalArrangement=Arrangement.spacedBy(BAR_TOOL_GAP),verticalAlignment=Alignment.CenterVertically){
   if(hasLibrarySearch(app.model))LibrarySearch(app)
   BellTool(app)
  }
  else{
   // The launcher's right side: the search bar, Notifications, Settings, the network and the clock.
   Box(Modifier.onFocusChanged{onTools[0]=it.hasFocus}){LauncherTools(app,active)}
  }
 }
}
/** A [Dot] drawn just past the top end of a word, taking no room. */
internal fun Modifier.endDot(color:Color)=drawWithContent{
 drawContent()
 val r=DOT.toPx()/2;val x=if(layoutDirection==androidx.compose.ui.unit.LayoutDirection.Rtl)-r-1.dp.toPx() else size.width+r+1.dp.toPx()
 drawCircle(color,r,androidx.compose.ui.geometry.Offset(x,size.height*0.25f))
}
/** The bar's own height, under the safe top margin. */
internal val BAR_H=52.dp
/** How far below the bar its cached layer reaches: room for the text shadow under the clock's date. */
private val BAR_SPILL=16.dp
/** [c] grown by [sx] on each side and [sy] below, for content drawn past the room it takes (bounded sides only). */
internal fun spilled(c:androidx.compose.ui.unit.Constraints,sx:Int,sy:Int)=androidx.compose.ui.unit.Constraints(
 minWidth=c.minWidth+2*sx,maxWidth=if(c.hasBoundedWidth)c.maxWidth+2*sx else c.maxWidth,
 minHeight=c.minHeight,maxHeight=if(c.hasBoundedHeight)c.maxHeight+sy else c.maxHeight)
/** A tab's room at its sides: less than before so the bar holds the Library's Filter and Search. */
private val TAB_PAD=10.dp
private const val TAB_GROW=0.1f
/** MyGS Launcher: the open tab's white pill, and how much of the bar's ink the other tabs keep. */
internal const val TAB_PILL=0.15f
internal const val TAB_REST=0.55f
private val UNDERLINE_Y=40.dp
private val UNDERLINE_H=3.dp
/** How far a bar item scaled about its centre to [scale] at focus [progress] moves toward its end, so its start edge holds still. */
internal fun startHold(scale:Float,progress:Float,width:Float,rtl:Boolean)=(scale-1f)*progress*width/2f*(if(rtl)-1f else 1f)

/** One filter or sort change asked for ([TvNav.filterAsk]): a new instance each time, so the same filters asked twice still count. */
class FilterAsk(val next:Filters)
