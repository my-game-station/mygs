package app.mygs.receiver.tv

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.layout.onPlaced
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.runtime.derivedStateOf
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.Dp
import app.mygs.core.start.StartLog
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import app.mygs.ui.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.launch
import app.mygs.receiver.BuildConfig
import app.mygs.ui.R
import app.mygs.ui.tr
import app.mygs.ui.SettingIcon

/** MyGS Launcher Home rows. */
enum class HomeRow { INPUTS, APPS, GAMES }

/**
 * Home's navigable rows, in fixed order. An empty or disabled Inputs row still has a layout slot but takes no focus.
 * Games always keeps its place under Apps, shown once a library is known.
 */
fun homeRows(inputs:Int?,showInputs:Boolean)=
 listOfNotNull(HomeRow.INPUTS.takeIf{showInputs&&(inputs==null||inputs>0)},HomeRow.APPS,HomeRow.GAMES)
/** The row Up goes to from [row]; null is the top bar. */
fun rowAbove(row:HomeRow,rows:List<HomeRow>)=rows.getOrNull(rows.indexOf(row)-1)
/** What B does on Home: back to the row's first item, then from another row to Apps; on Apps' first app it stays. */
enum class HomeBack{FIRST,APPS,STAY}
fun homeBack(row:HomeRow,index:Int)=when{index>0->HomeBack.FIRST;row==HomeRow.APPS->HomeBack.STAY;else->HomeBack.APPS}

/** The row Home opens on (Settings › Home › Start on). */
fun startRow(startOn:String)=if(startOn=="games")HomeRow.GAMES else HomeRow.APPS

/** A tile on the Apps row: an app, or (every app hidden) the way to show them again. */
sealed interface AppTile { data class App(val app:HomeApp):AppTile; data object Unhide:AppTile }
/** An app wears the hidden mark while Show hidden apps stands it in the row: only a hidden app, only then. */
fun hiddenBadge(pkg:String,hidden:Set<String>,showHidden:Boolean)=showHidden&&pkg in hidden
/** Search in the bar narrows the Apps row too, by name. */
fun appMatches(app:HomeApp,query:String)=app.label.contains(query.trim(),ignoreCase=true)
fun appTiles(apps:List<HomeApp>):List<AppTile> =if(apps.isEmpty())listOf(AppTile.Unhide) else apps.map{AppTile.App(it)}

/** Home's rows' focus memory ([remembered]); [TvNav.goHome] forgets it. */
internal const val HOME_SCREEN="home"
private const val SCREEN=HOME_SCREEN
internal val INPUT_W=150.dp;private val INPUT_H=85.dp
internal val BANNER_W=176.dp;private val BANNER_H=99.dp
/**
 * MyGS Launcher: the resting gap between Inputs' and Apps' tiles, wide enough that a tile lifted to [FocusLook.TILE] keeps
 * 12 to 16 dp of air to its neighbours past [liftReach] and never touches one.
 */
internal val HOME_TILE_GAP=if(BuildConfig.LAUNCHER)30.dp else 16.dp
/**
 * How far a lifted tile of [width] reaches past its sides; a row's first tile rests this far in, so its lifted edge meets
 * the content start. None with Reduce motion on, where tiles do not lift, so the first tile stays under the row's title.
 */
internal fun rowLift(width:androidx.compose.ui.unit.Dp,reduced:Boolean)=if(BuildConfig.LAUNCHER&&!reduced)liftReach(width,FocusLook.TILE.scale) else 0.dp
/** An app's icon on its tile when it has no TV banner. */
private val ICON=56.dp
private val APP_LABEL_GAP=14.dp

/** An icon tile's background: the average of the icon's opaque pixels at three tenths, dark enough under white focus; null with none. */
fun iconTint(pixels:IntArray):Int?{
 var r=0L;var g=0L;var b=0L;var n=0
 for(p in pixels){if((p ushr 24)<128)continue;r+=p shr 16 and 255;g+=p shr 8 and 255;b+=p and 255;n++}
 if(n==0)return null
 fun c(sum:Long)=(sum/n*3/10).toInt()
 return (0xFF shl 24) or (c(r) shl 16) or (c(g) shl 8) or c(b)
}
private val ROW_GAP=28.dp
/** Where a row's title and first item start inside Home (which sits in the safe margin): the shared content start. */
private val ROW_START=Tv.ContentStart-Tv.SafeX
/** A row's title over its first tiles: Inputs' and Apps' rows start their tiles 12 dp under it. */
internal val GAMES_TITLE_GAP=12.dp
/**
 * The Shelf's room above its covers, for a lifted cover's halo: on Home it rises behind the Games title instead, so the
 * title sits [GAMES_TITLE_GAP] over its covers as the other rows' titles do over their tiles.
 */
internal val GAMES_HALO_ROOM=if(BuildConfig.LAUNCHER)SHELF_TOP-GAMES_TITLE_GAP else 0.dp

/**
 * Home's apps and inputs, read off the main thread and kept for Home's lifetime. Apps follow installs and removals;
 * the system's live input scan follows the kept rows.
 */
class HomeLists(context:android.content.Context){
 val installed=InstalledApps(context)
 internal val banners=AppBanners({context.cacheDir.resolve("tv_app_banners")},installed)
 val tvInputs by lazy{TvInputs(context)}
 private val prefs=context.getSharedPreferences("tv_home_lists",android.content.Context.MODE_PRIVATE)
 /** The Apps tools' Show hidden: hidden apps stand in the row, dimmed, for this session only. */
 var showHidden by mutableStateOf(false)
 var apps by mutableStateOf<List<HomeApp>?>(null);private set
 var inputs by mutableStateOf<List<HomeInput>?>(null);private set

 suspend fun loadApps(afterReveal:suspend ()->Unit){
  apps=withContext(Dispatchers.IO){restoreApps(prefs.getString("apps_v1",null))}?:queryApps(emptyList(),null)
  installed.changes.collect{pkg->
   afterReveal()
   apps=queryApps(apps.orEmpty(),pkg)
  }
 }

 suspend fun readKeptInputs(){
  inputs=withContext(Dispatchers.IO){restoreInputs(prefs.getString("inputs_v1",null))}
 }

 suspend fun refreshInputs(){inputs=withContext(Dispatchers.IO){scanInputs()}}

 suspend fun watchInputs(){
  val changes=withContext(Dispatchers.IO){tvInputs.changes}
  inputScans(changes,::scanInputs).collect{inputs=it}
 }

 private fun scanInputs()=tvInputs.list().also{fresh->
  val kept=keepInputs(fresh)
  if(kept!=prefs.getString("inputs_v1",null))prefs.edit().putString("inputs_v1",kept).apply()
 }

 private suspend fun queryApps(previous:List<HomeApp>,changed:String?)=withContext(Dispatchers.IO){
  refreshAppBanners(previous,installed.list(),changed).also{fresh->
   banners.keep(fresh)
   val kept=keepApps(fresh)
   if(kept!=prefs.getString("apps_v1",null))prefs.edit().putString("apps_v1",kept).apply()
  }
 }
}

/**
 * MyGS Launcher Home, top to bottom: Inputs, Apps and Games. Inputs always stay above Apps, even when they arrive later. Moving between rows slides the page
 * ([homeShift]); each row keeps its scroll and focus ([HomeMemory], [TvNav.libraryShelf]).
 * The focused row is [TvNav.homeRow]: focus writes it, and a write from outside moves focus to that row.
 */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
fun HomeRows(app:TvApp,lists:HomeLists){
 val nav=app.nav;val launcher=app.ui.settings.launcher;val mem=nav.homeMemory
 val installed=lists.installed
 val start=checkNotNull(app.launcherReveal)
 val all=lists.apps
 val showInputs=launcher.showInputs
 val shownInputs=if(showInputs)visibleInputs(lists.inputs.orEmpty(),launcher.hiddenInputs) else emptyList()
 val rows=homeRows(lists.inputs?.let{shownInputs.size},showInputs)
 LaunchedEffect(rows){if(nav.homeRow !in rows)nav.homeRow=HomeRow.APPS}
 val hidden=launcher.hiddenApps
 val arranged=all?.let{arrangeApps(it,launcher.appOrder,if(lists.showHidden)emptySet() else hidden)}
 val query=libraryQuery
 val apps=arranged?.let{a->appTiles(a.filter{appMatches(it,query)})}.orEmpty()
 val visible=apps.mapNotNull{(it as? AppTile.App)?.app?.pkg}
 // Each app's Android notifications, counted once, so a notice change does not recount on every tile.
 val notices=LocalNotices.current
 val counts=remember(notices){notices.groupingBy{it.pkg}.eachCount()}
 // The menu of an app or an input, and the app being moved.
 var menuApp by remember{mutableStateOf<HomeApp?>(null)};var menuInput by remember{mutableStateOf<HomeInput?>(null)}
 var moving by remember{mutableStateOf<String?>(null)}
 // The order before Move started: B puts it back, A keeps the new one.
 var moveFrom by remember{mutableStateOf(emptyList<String>())}
 fun startMove(pkg:String){moveFrom=launcher.appOrder;moving=pkg}
 // The Apps row's tools (Left on its first app).
 var tools by remember{mutableStateOf(false)}
 // The dots morph into the tools and back as they open and close.
 val toolsMorph=rememberToolsMorph{tools}
 // Only a new Left on the first app opens them: a held one stops there ([ToolsGate]).
 val toolsGate=remember{ToolsGate()}
 val toolsFirst=remember{androidx.compose.ui.focus.FocusRequester()}
 val gamesEntry=remember{androidx.compose.ui.focus.FocusRequester()}
 // The tile a closed menu hands focus back to: the panel's own restore loses the race to the tab bar.
 val requesters=remember{HashMap<String,androidx.compose.ui.focus.FocusRequester>()}
 fun requester(id:String)=requesters.getOrPut(id){androidx.compose.ui.focus.FocusRequester()}
 var refocus by remember{mutableStateOf<String?>(null)}
 // The Apps row's apps as they stand now (read when needed, not from this composition).
 fun shownApps()=lists.apps?.let{arrangeApps(it,launcher.appOrder,if(lists.showHidden)emptySet() else launcher.hiddenApps)}.orEmpty().filter{appMatches(it,libraryQuery)}.map{it.pkg}
 fun appsEntry()=rowEntry(mem.lastApp,shownApps().map{"app:$it"})?:"app:unhide"
 fun firstApp()=shownApps().firstOrNull()
 fun shownInputIds()=visibleInputs(lists.inputs.orEmpty(),launcher.hiddenInputs).map{"input:${it.id}"}
 val at=mem.at
 // The rows' scroll lives in [TvNav]: B scrolls a row back to its start before focusing its first tile, which is not composed while off screen.
 val inputsRow=mem.inputs;val appsRow=mem.apps
 fun focusGames()=nav.focusShelf?.invoke()?:runCatching{gamesEntry.requestFocus()}.getOrDefault(false)
 // A surviving key keeps its focus through a live refresh. If that tile left, keep its slot or return to Apps.
 val inputIds=shownInputs.map{"input:${it.id}"}
 val appIds=if(visible.isEmpty())listOf("app:unhide") else visible.map{"app:$it"}
 LaunchedEffect(appIds,inputIds){
  if(nav.top!=Route.Home(Tab.LIBRARY)||nav.inTabs||nav.overlayOpen)return@LaunchedEffect
  if(all==null)return@LaunchedEffect
  val row=nav.homeRow
  val last=mem.last?:return@LaunchedEffect
  when{
   row==HomeRow.INPUTS&&last.startsWith("input:")&&last !in inputIds->{
    if(inputIds.isEmpty())nav.homeRow=HomeRow.APPS
    else{
     val index=mem.at[0].coerceIn(inputIds.indices)
     inputsRow.scrollToItem(index);refocus=inputIds[index]
    }
   }
   row==HomeRow.APPS&&last.startsWith("app:")&&last !in appIds->{
    val index=mem.at[1].coerceIn(appIds.indices)
    appsRow.scrollToItem(index);refocus=appIds[index]
   }
  }
 }
 val bannerDensity=LocalDensity.current
 val bannerPx=with(bannerDensity){BANNER_W.roundToPx().coerceAtLeast(1)}
 LaunchedEffect(start,all,bannerDensity.density,bannerPx){
  if(!start.cold||all==null||app.homePresented)return@LaunchedEffect
  // Ask the actual row which tiles are visible: density and the last partially visible tile both matter.
  val page=snapshotFlow{appsRow.layoutInfo.visibleItemsInfo.map{it.key as String}}.first{it.isNotEmpty()}
   .filter{it!="unhide"}
  start.visibleApps=page
  val byPkg=all.associateBy{it.pkg}
  start.banners=withContext(Dispatchers.IO){page.associateWith{pkg->
   byPkg[pkg]?.let{lists.banners.load(it,bannerDensity.density.toBits(),bannerPx,diskOnly=true)}
  }}
 }
 val view=LocalView.current
 val hiddenPage=LocalPageHidden.current
 val firstHomeDraw=remember{
  Modifier.drawWithContent{
   drawContent()
   if(!start.cold&&!app.homePresented&&!hiddenPage())view.post{app.homePresented=true}
  }
 }
 val topBarHome=Route.Home(Tab.LIBRARY)
 val scope=androidx.compose.runtime.rememberCoroutineScope()
 // A moved app stays in the row's focus slot: the row scrolls under it once the new order is laid out.
 fun slotApp(pkg:String){scope.launch{androidx.compose.runtime.withFrameNanos{};shownApps().indexOf(pkg).takeIf{it>=0}?.let{appsRow.animateScrollToItem(it)}}}
 // B or Back while moving: the app goes back where it started. Through the Back hook the root has already played the cue.
 fun cancelMove(cue:Boolean=true){val pkg=moving?:return;launcher.changeAppOrder(moveFrom);moving=null;if(cue)app.ui.cue(Cue.BACK);slotApp(pkg)}
 // Each tile's layout, so its menu opens beside it: the bounds are read only when a menu opens.
 val coords=remember{HashMap<String,androidx.compose.ui.layout.LayoutCoordinates>()}
 fun boundsOf(key:String)=coords[key]?.takeIf{it.isAttached}?.boundsInRoot()?:androidx.compose.ui.geometry.Rect.Zero
 // Read in the effect, not in this composition: handing focus back recomposes none of Home's rows.
 LaunchedEffect(Unit){snapshotFlow{refocus}.collectLatest{id->
  if(id==null)return@collectLatest
  // Stops once a direction key is pressed: a quick press after B or a closed menu is never pulled back.
  val keys=app.ui.keys
  for(n in 0 until 20){if(app.ui.keys!=keys)break;runCatching{requester(id).requestFocus()};kotlinx.coroutines.delay(30)}
  refocus=null
 }}
 // The tools take focus once composed; the search, opened from its tool, gives it back to the tools when it closes.
 // Read in the effect, not in this composition: opening the tools recomposes none of Home's rows.
 LaunchedEffect(Unit){
  androidx.compose.runtime.snapshotFlow{tools&&!nav.searchOpen}.collectLatest{want->
   if(want)repeat(10){if(runCatching{toolsFirst.requestFocus()}.getOrDefault(false))return@collectLatest;kotlinx.coroutines.delay(30)}
  }
 }
 // Back to the app the tools opened from, or the first app when Show hidden took it away. Focus moves before the tools
 // close, as on the Shelf: closed first, the focused tool stops taking focus and Compose drops focus for a frame, which
 // cost the close's first frame about 80 ms on the TV (round 8). [refocus] still asks again if the request misses.
 fun closeTools(){
  val id=mem.last?.takeIf{it.removePrefix("app:") in shownApps()}?:firstApp()?.let{"app:$it"}?:"app:unhide"
  runCatching{requester(id).requestFocus()};tools=false;refocus=id
 }
 val appTools=remember(lists.showHidden){listOf(
  searchTool(app,SearchScope.APPS),
  // Hidden apps join the row, dimmed, where their menu can unhide them; the tools stay open.
  if(lists.showHidden)RowTool(R.drawable.ic_eye_off,tr("Hide hidden")){lists.showHidden=false}
  else RowTool(R.drawable.ic_eye,tr("Show hidden")){lists.showHidden=true},
  RowTool(R.drawable.ic_arrow_left_right,tr("Reorder")){mem.last?.removePrefix("app:")?.takeIf{it in shownApps()}?.let{startMove(it)};closeTools()},
 )}
 // A menu opens over the whole screen: the screen dims, the tile lifts, the menu grows out of its side.
 LaunchedEffect(menuApp){
  val a=menuApp?:return@LaunchedEffect
  val key="app:${a.pkg}"
  fun done(){nav.layer=null;menuApp=null;refocus=key}
  val isHidden=a.pkg in launcher.hiddenApps
  val anchor=boundsOf(key)
  nav.layer={AnchoredMenu(app,anchor,key,listOf(
   MenuChoice("Move",R.drawable.ic_arrow_left_right){startMove(a.pkg);refocus=key},
   if(isHidden)MenuChoice("Unhide",R.drawable.ic_eye){launcher.showApp(a.pkg);refocus=key}
   else MenuChoice("Hide",R.drawable.ic_eye_off){
    // Focus goes to the app that takes its place; with Show hidden on, the app stays in the row, dimmed.
    val order=apps.mapNotNull{(it as? AppTile.App)?.app?.pkg};val at=order.indexOf(a.pkg)
    launcher.hideApp(a.pkg);refocus=if(lists.showHidden)key else (order.getOrNull(at+1)?:order.getOrNull(at-1))?.let{"app:$it"}
   },
   MenuChoice("App info",R.drawable.ic_info){installed.info(a.pkg)},
   // A system app cannot be removed: no Uninstall for it.
   MenuChoice("Uninstall",R.drawable.ic_trash_2,danger=true){installed.uninstall(a.pkg)}.takeIf{a.removable},
  ).filterNotNull()){done()}}
 }
 LaunchedEffect(menuInput){
  val i=menuInput?:return@LaunchedEffect
  val key="input:${i.id}"
  val anchor=boundsOf(key)
  nav.layer={AnchoredMenu(app,anchor,key,listOf(
   MenuChoice("Switch to ${i.label}",R.drawable.ic_tv){lists.tvInputs.open(i.id)},
   MenuChoice("Hide",R.drawable.ic_eye_off){launcher.hideInput(i.id)},
  ),title=i.label){nav.layer=null;menuInput=null;refocus=key}}
 }
 // The Home key ([TvNav.goHome]): the tools close, a move is put down, the rows go back to their start, the first app takes focus.
 LaunchedEffect(nav.homeReset){
  if(!nav.homeReset)return@LaunchedEffect
  nav.homeReset=false;tools=false;moving=null;mem.reset()
  inputsRow.scrollToItem(0);appsRow.scrollToItem(0)
  refocus=firstApp()?.let{"app:$it"}?:"app:unhide"
 }
 // Whether Home holds focus now, and the row that last had it (not state: read only when a row is asked for).
 var holds by remember{mutableStateOf(false)}
 val focusIn=remember{arrayOfNulls<HomeRow>(1)}
 var appsFocused by remember{mutableStateOf(false)}
 // A late Games row can take initial focus only after Apps had it and the player left it alone.
 LaunchedEffect(Unit){
  snapshotFlow{
   Triple(nav.top==topBarHome&&appsFocused&&!nav.overlayOpen&&start.games.value==1f,nav.focusShelf,nav.startInteracted)
  }.collectLatest{(onApps,request,interacted)->
   if(!startOnGames(app.startOn,onApps,request!=null,interacted))return@collectLatest
   androidx.compose.runtime.withFrameNanos{}
   if(!nav.startInteracted&&appsFocused&&nav.top==topBarHome&&!nav.overlayOpen&&request?.invoke()==true)
    nav.startInteracted=true
  }
 }
 // With a touchscreen Android starts in touch mode, where nothing is focusable. The remote's first press leaves it and
 // focus would land on the first tab: Home takes it back to the tile it last had, else the first app.
 val inputMode=androidx.compose.ui.platform.LocalInputModeManager.current.inputMode
 LaunchedEffect(inputMode){
  if(inputMode==androidx.compose.ui.input.InputMode.Keyboard&&!holds&&nav.homeRow!=HomeRow.GAMES){
   kotlinx.coroutines.delay(30)
   refocus=mem.last?:arranged?.firstOrNull()?.let{"app:${it.pkg}"}?:"app:unhide"
  }
 }
 // B or Back while moving puts the app down; otherwise [homeBack]. The app root answers B before any tile could.
 // The Games row (the Shelf) has its own hook, set as focus enters it.
 val hook=remember{arrayOfNulls<()->Boolean>(1)}
 // Keyed on the menus too: a side panel's close clears the Back hook, so it is set again when one closes.
 androidx.compose.runtime.DisposableEffect(moving,menuApp,menuInput){
  val back={
   if(moving!=null)cancelMove(cue=false)
   // Back on the open tools closes them, back to the app they opened from (the root has played the cue).
   else if(tools)closeTools()
   else{
    val row=nav.homeRow;val first=firstApp()
    // On the Games row the Shelf answers B; with no Shelf (no games, no host) B still goes up to Apps.
    if(row==HomeRow.GAMES){app.ui.cue(Cue.BACK);nav.homeRow=HomeRow.APPS}
    else when(homeBack(row,at[if(row==HomeRow.INPUTS)0 else 1])){
     HomeBack.FIRST->{app.ui.cue(Cue.BACK);val ins=row==HomeRow.INPUTS
      scope.launch{(if(ins)inputsRow else appsRow).scrollToItem(0);refocus=if(ins)shownInputIds().firstOrNull() else first?.let{"app:$it"}}}
     HomeBack.APPS->{app.ui.cue(Cue.BACK);scope.launch{appsRow.scrollToItem(0);refocus=first?.let{"app:$it"}}}
     HomeBack.STAY->{}
    }
   }
   true
  }
  hook[0]=back
  if(menuApp==null&&menuInput==null&&nav.homeRow!=HomeRow.GAMES)nav.onBack=back
  onDispose{if(nav.onBack===back)nav.onBack=null}
 }
 // Focus entered a row: it is Home's focused row now, and Inputs and Apps take Back from the Shelf.
 fun entered(id:HomeRow){
  focusIn[0]=id
  if(nav.homeRow!=id)nav.homeRow=id
  if(id!=HomeRow.GAMES&&!nav.panelOpen)hook[0]?.let{nav.onBack=it}
 }
 // A row asked for from outside (Up or B on the Games row, a search result, Start on): focus goes to it.
 // Watched, not read here: a row change must not recompose all of Home. At start (the first value) the rows' own
 // remembered focus decides.
 LaunchedEffect(Unit){snapshotFlow{nav.homeRow}.drop(1).collectLatest{want->
  if(focusIn[0]==want||nav.overlayOpen)return@collectLatest
  when(want){
   HomeRow.GAMES->repeat(20){if(focusGames())return@collectLatest;kotlinx.coroutines.delay(30)}
   // Asked at once, then kept asking ([refocus]): a key pressed before focus arrives is not left with the old row.
   HomeRow.APPS->appsEntry().let{runCatching{requester(it).requestFocus()};refocus=it}
   HomeRow.INPUTS->rowEntry(mem.lastInput,shownInputIds())?.let{runCatching{requester(it).requestFocus()};refocus=it}
  }
 }}
 // As on the Shelf (and in Projectivy), the focused tile sits in a fixed slot at the row's start; the row moves under it.
 val rtl=androidx.compose.ui.platform.LocalLayoutDirection.current==androidx.compose.ui.unit.LayoutDirection.Rtl
 val density=LocalDensity.current
 // MyGS Launcher: as on the Shelf, the slot and the row's ends sit a lift further in, so a lifted first, pinned or last
 // tile's edge meets the content start or end.
 val reduced=app.ui.reduced
 fun slotFor(w:androidx.compose.ui.unit.Dp)=with(density){SlotSpec((ROW_START+ROW_BLEED+rowLift(w,reduced)).toPx(),rtl)}
 val inputsSlot=remember(density,rtl,reduced){slotFor(INPUT_W)}
 val slot=remember(density,rtl,reduced){slotFor(BANNER_W)}
 // Each row's top and height in the column, and the Shelf's top under the Games row's title: written as they are placed.
 val tops=remember{androidx.compose.runtime.mutableStateMapOf<HomeRow,Pair<Float,Float>>()}
 val gamesBody=remember{androidx.compose.runtime.mutableFloatStateOf(0f)}
 val header=remember{mutableStateOf(nav.homeRow==HomeRow.GAMES)}
 val shift=remember{androidx.compose.animation.core.Animatable(0f)}
 var positioned by remember{mutableStateOf(false)}
 // Inputs' and Apps' cards with room for their halo and shadow inside the row's clip ([liftRoom]).
 fun padFor(w:androidx.compose.ui.unit.Dp)=PaddingValues(start=ROW_START+ROW_BLEED+rowLift(w,reduced),top=12.dp+LIFT_ROOM_ABOVE,end=ROW_START+ROW_BLEED+rowLift(w,reduced),bottom=12.dp+LIFT_ROOM_BELOW)
 val inputsPadding=remember(reduced){padFor(INPUT_W)}
 val liftPadding=remember(reduced){padFor(BANNER_W)}
 // The rows run on to the screen's edges past the side margins; the first item keeps its place.
 // Inputs and Apps are clipped at Home's top ([underBar]): slid up they never draw over the top bar. The Games row is not:
 // its focused cover's halo rises over the bar whole, with no straight cut.
 BoxWithConstraints(Modifier.fillMaxSize().toScreenEdges(ROW_BLEED).onFocusChanged{holds=it.hasFocus}){
  val viewport=maxHeight
  val viewportPx=with(density){viewport.toPx()}
  // The page slides to the focused row, read in the draw phase only. A newer target replaces the move under way, from
  // where it is: held keys never queue moves, and while a key repeats each move is short ([Motion.page]). The first
  // position is taken at once.
  LaunchedEffect(viewportPx){
   var focused:HomeRow?=null
   snapshotFlow{nav.homeRow.let{it to homeShift(it,tops,viewportPx,gamesBody.floatValue)}}.collectLatest{(row,target)->
    if(target==null)return@collectLatest
    val sameRow=focused==row
    focused=row
    stageGamesHeader(row==HomeRow.GAMES,header.value,{androidx.compose.runtime.withFrameNanos{}},{header.value=it}){
     if(!positioned||app.ui.reduced||sameRow){shift.snapTo(target);positioned=true}
     else shift.animateTo(target,Motion.page(app.ui.fastMove))
    }
   }
  }
  // Unbounded: the rows and the Games row (a whole screen tall) are laid out at their full height, not squeezed into Home's.
  val offset={if(positioned)shift.value else homeShift(nav.homeRow,tops,viewportPx,gamesBody.floatValue)?:0f}
  Column(firstHomeDraw.fillMaxWidth().wrapContentHeight(Alignment.Top,unbounded=true).graphicsLayer{translationY=offset()},verticalArrangement=Arrangement.spacedBy(ROW_GAP)){
   androidx.compose.runtime.CompositionLocalProvider(androidx.compose.foundation.gestures.LocalBringIntoViewSpec provides slot){
   // Keep the slot even when no input tiles are visible, so a live scan cannot move Apps or Games.
   HomeRowBox(HomeRow.INPUTS,"Inputs",Glyph.INPUT,{nav.homeRow},tops,::entered,modifier=Modifier.underBar(HomeRow.INPUTS,tops,offset),arrival={if(shownInputs.isEmpty())0f else start.inputs.value}){
    androidx.compose.runtime.CompositionLocalProvider(androidx.compose.foundation.gestures.LocalBringIntoViewSpec provides inputsSlot){
    LazyRow(Modifier.height(INPUT_H+24.dp).liftRoom(LIFT_ROOM_ABOVE,LIFT_ROOM_BELOW),state=inputsRow,horizontalArrangement=Arrangement.spacedBy(HOME_TILE_GAP),contentPadding=inputsPadding){
     itemsIndexed(shownInputs,key={_,i->i.id}){index,i->
      val id="input:${i.id}"
      val press=rememberHoldPress();val open={lists.tvInputs.open(i.id)}
      InputTile(i,Modifier.onPlaced{coords[id]=it}.remembered(SCREEN,id,active={nav.homeRow!=HomeRow.GAMES}).focusRequester(requester(id)).onMenu{menuInput=i}
       .holdPress(press,app.ui::cue,open){menuInput=i},{at[0]=index;mem.last=id;mem.lastInput=id},{press.touchHeld=true},anchorId=id,onClick=open)
     }
    }
   }
   }
   HomeRowBox(HomeRow.APPS,"Apps",Glyph.APPS,{nav.homeRow},tops,::entered,toolsOpen={tools},modifier=Modifier.underBar(HomeRow.APPS,tops,offset).onFocusChanged{appsFocused=it.hasFocus}.onPreviewKeyEvent{e->
    if(e.key!=Key.DirectionDown||e.type!=KeyEventType.KeyDown||!appsDownToGames(moving,tools))false
    else start.gamesShown&&focusGames()
   // Up from below lands on the last app, not on the tile nearest the centre.
   // shortcut: an entry scrolled out of the row is not composed, so focus falls back to the nearest tile; scroll to it first if that shows up.
   }.focusProperties{onEnter={if(requestedFocusDirection==FocusDirection.Up)runCatching{requester(appsEntry()).requestFocus()}}}.focusGroup(),arrival={start.apps.value}){
    val markApps=remember(apps.isNotEmpty()){booleanArrayOf(false)}
    if(all!=null){
    Box{
    LazyRow(Modifier.drawWithContent{
     drawContent()
     if(!markApps[0]&&apps.any{it is AppTile.App}&&!hiddenPage()){markApps[0]=true;StartLog.once("apps")}
    }.rowToolsShift({tools}).liftRoom(LIFT_ROOM_ABOVE,LIFT_ROOM_BELOW),state=appsRow,horizontalArrangement=Arrangement.spacedBy(HOME_TILE_GAP),contentPadding=liftPadding){
     itemsIndexed(apps,key={_,t->if(t is AppTile.App)t.app.pkg else "unhide"}){index,t->
      when(t){
       is AppTile.App->{
        val pkg=t.app.pkg;val isMoving=moving==pkg
        val move=Modifier.onPreviewKeyEvent{e->
         if(!isMoving)return@onPreviewKeyEvent false
         // Moving: Left and Right carry the app along the row and save the order; A keeps the new place, B puts it back.
         // Back is taken here, on its release: left to Android, Compose would spend it as a focus exit.
         val k=moveKey(e.nativeKeyEvent.keyCode)
         if(e.type==KeyEventType.KeyDown)when(k){
          MoveKey.LEFT,MoveKey.RIGHT->{val order=arranged.orEmpty().map{it.pkg};launcher.changeAppOrder(moveApp(order,pkg,if((k==MoveKey.LEFT)!=rtl)-1 else 1,visible));app.ui.cue(Cue.NAVIGATE);slotApp(pkg)}
          MoveKey.PUT->{moving=null;app.ui.cue(Cue.CONFIRM)}
          else->{}
         }
         else if(e.type==KeyEventType.KeyUp&&k==MoveKey.CANCEL&&!e.nativeKeyEvent.isCanceled)cancelMove()
         true
        }
        // MyGS Launcher: Left on the row's first app opens the row's tools.
        val first=index==0
        val toTools=Modifier.onPreviewKeyEvent{e->
         if(!BuildConfig.LAUNCHER||!first||isMoving||e.key!=(if(rtl)Key.DirectionRight else Key.DirectionLeft))false
         else{if(e.type==KeyEventType.KeyDown&&toolsGate.opens(app.ui,e.nativeKeyEvent)){app.ui.cue(Cue.NAVIGATE);tools=true};true}
        }
        val id="app:$pkg"
        // A held key opens the menu as the hold is reached, a finger once lifted; the rest of that press never starts Move.
        val press=rememberHoldPress()
        val click={if(isMoving){moving=null;app.ui.cue(Cue.CONFIRM)}else installed.launch(pkg)}
        // MyGS Launcher: three dots before the first app say the row's tools lie past it.
        val dots=if(BuildConfig.LAUNCHER&&first)Modifier.toolDots(toolsMorph,rowLift(BANNER_W,reduced)+TOOL_DOTS_GAP,LocalRowShade.current) else Modifier
        val loadBanner=remember(pkg,index){derivedStateOf{appsRow.layoutInfo.visibleItemsInfo.any{it.key==pkg}}}
        AppBanner(lists.banners,t.app,isMoving,dots.onPlaced{coords[id]=it}.remembered(SCREEN,id,first=first,active={nav.homeRow!=HomeRow.GAMES}).focusRequester(requester(id)).then(move).then(toTools).onMenu{menuApp=t.app}
         .holdPress(press,app.ui::cue,click){if(isMoving)click() else menuApp=t.app},{
         at[1]=index;mem.last=id;mem.lastApp=id
         if(first)toolsGate.arrived(app.ui.directionHeld,app.ui.directionUps)
         // Focus reached an app some other way (touch, the mouse): the tools close and a move elsewhere is put down.
         tools=false;if(moving!=null&&moving!=pkg)moving=null
        },{press.touchHeld=true},count=counts[pkg]?:0,hidden=hiddenBadge(pkg,hidden,lists.showHidden),anchorId=id,loadArt=loadBanner.value&&(!start.cold||app.homePresented),
         primed=start.banners[pkg],
         // Reordered, each app slides to its new place: the moved app over its neighbour, the neighbour under it.
         itemModifier=Modifier.animateItem(fadeInSpec=null,placementSpec=androidx.compose.animation.core.tween(MOVE_MS,easing=Motion.Easing),fadeOutSpec=null),onClick=click)
       }
       AppTile.Unhide->Column(verticalArrangement=Arrangement.spacedBy(APP_LABEL_GAP)){UnhideTile((LocalHomeFrost.current?.run{Modifier.aroundMenu(outset=24.dp)}?:Modifier).remembered(SCREEN,"app:unhide",first=true,active={nav.homeRow!=HomeRow.GAMES}).focusRequester(requester("app:unhide"))){lists.showHidden=true;refocus=firstApp()?.let{"app:$it"}};Txt(" ",Tv.Row)}
      }
     }
    }
    // The tools stand at the row's start, centred on the tiles, while the row slides over; composed while closed too, so Left only flips state.
    if(BuildConfig.LAUNCHER)RowTools(app,appTools,toolsMorph,Modifier.align(Alignment.TopStart).padding(start=ROW_START+ROW_BLEED,top=12.dp+(BANNER_H-120.dp)/2),onExitRight={closeTools()},firstFocus=toolsFirst)
    }
   }
   }
   }
   // The Games row: the whole Library as a Shelf, a screen tall, inside the side margins (it runs on to the edges itself).
   // An Up that comes while focus is still on the Shelf after an earlier Up asked for the row above goes one row further:
   // it is not spent on the Shelf.
   if(HomeRow.GAMES in rows)HomeRowBox(HomeRow.GAMES,"Games",Glyph.PAD,{nav.homeRow},tops,::entered,toolsOpen={nav.shelfTools.value},modifier=Modifier.focusRequester(gamesEntry).focusGroup().onPreviewKeyEvent{e->
    if(e.key!=Key.DirectionUp||nav.homeRow==HomeRow.GAMES)false
    else{if(e.type==KeyEventType.KeyDown)rowAbove(nav.homeRow,rows)?.let{nav.homeRow=it};true}
   },arrival={start.games.value}){
    // The Shelf draws its own covers: dimmed here as a whole (ModulateAlpha, no offscreen layer).
    val shade=LocalRowShade.current
    Box(Modifier.offset{androidx.compose.ui.unit.IntOffset(0,-GAMES_HALO_ROOM.roundToPx())}.fillMaxWidth().padding(horizontal=ROW_BLEED).height(viewport).onPlaced{gamesBody.floatValue=it.positionInParent().y}
     .graphicsLayer{alpha=1f-shade();compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha}){
     androidx.compose.runtime.CompositionLocalProvider(LocalGamesHeader provides header){LibraryBody(app)}
    }
   }
  }
 }
}

/**
 * How dark a row's tiles are drawn, 0 (lit) to [ROW_SHADE] (another row has focus): read in the draw phase only. Each
 * tile darkens its own colours ([shaded], [shadeFilter]) and stays opaque; only small parts (text, badges) fade.
 */
internal val LocalRowShade=androidx.compose.runtime.staticCompositionLocalOf<()->Float>{{0f}}
/** A row without focus draws at half brightness. */
internal const val ROW_SHADE=0.5f
/** [c] darkened by [shade] (0 leaves it). */
internal fun shaded(c:androidx.compose.ui.graphics.Color,shade:Float):androidx.compose.ui.graphics.Color{
 if(shade<=0f)return c
 val k=1f-shade.coerceAtMost(1f)
 return androidx.compose.ui.graphics.Color(c.red*k,c.green*k,c.blue*k,c.alpha)
}
/** A picture darkened by [shade] in its own draw; null (no filter) at 0. One filter per 1/255 step: no allocation per frame. */
internal fun shadeFilter(shade:Float):androidx.compose.ui.graphics.ColorFilter?{
 if(shade<=0f)return null
 val i=(shade.coerceAtMost(1f)*255f).toInt().coerceAtLeast(1)
 return shadeFilters[i]?:androidx.compose.ui.graphics.ColorFilter.tint(androidx.compose.ui.graphics.Color(1f-i/255f,1f-i/255f,1f-i/255f),androidx.compose.ui.graphics.BlendMode.Modulate).also{shadeFilters[i]=it}
}
// Drawn on the main thread only.
private val shadeFilters=arrayOfNulls<androidx.compose.ui.graphics.ColorFilter>(256)
/** A small part of a tile (text, a badge) fading with the row's shade, in a modulated layer of its own size. */
private fun Modifier.shadeFade(shade:()->Float)=graphicsLayer{alpha=1f-shade();compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha}

/**
 * One row: its title and content, dimmed while another row has focus ([focused], read here so a row change recomposes
 * no row's content: the shade reaches the tiles through [LocalRowShade]); it reports where it sits for the page's slide.
 */
@Composable
private fun HomeRowBox(id:HomeRow,title:String,glyph:Glyph,focused:()->HomeRow,tops:MutableMap<HomeRow,Pair<Float,Float>>,onFocus:(HomeRow)->Unit,modifier:Modifier=Modifier,
 /** The row's tools are open: its title slides aside with its items ([rowToolsShift]). */
 toolsOpen:()->Boolean={false},arrival:()->Float,
 content:@Composable ()->Unit){
 val dim=remember(id){mutableStateOf<androidx.compose.runtime.State<Float>?>(null)}
 HomeRowDimming(id,focused,dim)
 val shade=remember(id,focused,dim){{dim.value?.value?:rowShade(focused(),id)}}
 Column(modifier.fillMaxWidth()
  // On placement only, and only a change: the page's slide moves the column's layer, not the rows' places.
  .onPlaced{c->val at=c.positionInParent().y to c.size.height.toFloat();if(tops[id]!=at)tops[id]=at}
  .onFocusChanged{if(it.hasFocus)onFocus(id)}.startRise(LocalTvUi.current.reduced,arrival)){
  // The title is small: a modulated alpha costs nothing there. Games hides its title while it has focus: the Shelf
  // and its game view then take the page up to the bar.
  val frost=LocalHomeFrost.current
  Row(Modifier.rowToolsShift(toolsOpen).padding(start=ROW_START+ROW_BLEED,bottom=2.dp)
   .then(frost?.run{Modifier.aroundMenu(outset=12.dp)}?:Modifier).graphicsLayer{alpha=if(id==HomeRow.GAMES)shade() else 1f-shade();compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha},
   verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
   GlyphIcon(glyph,16.dp,Tv.Muted)
   Txt(title,Tv.ScreenTitle)
  }
  androidx.compose.runtime.CompositionLocalProvider(LocalRowShade provides shade){content()}
 }
}

private fun rowShade(focused:HomeRow,id:HomeRow)=if(focused==id)0f else ROW_SHADE

@Composable
private fun HomeRowDimming(id:HomeRow,focused:()->HomeRow,out:androidx.compose.runtime.MutableState<androidx.compose.runtime.State<Float>?>){
 // The row focus retargets the shade without invalidating the row's title or content.
 val dim=animateFloatAsState(rowShade(focused(),id),Motion.peer(),label="row")
 androidx.compose.runtime.SideEffect{out.value=dim}
}

/**
 * A row's alpha as the page slides it up under the top bar: whole while its top is in Home ([top] at or below 0), gone
 * once [UNDER_BAR_FADE] of its [height] has passed Home's top, so no half row sits cut under the bar.
 */
internal const val UNDER_BAR_FADE=0.6f
internal fun underBarAlpha(top:Float,height:Float)=if(height<=0f)1f else (1f+top/(height*UNDER_BAR_FADE)).coerceIn(0f,1f)
/** [underBarAlpha] for [row] in the draw phase (modulated, no offscreen layer), clipped at Home's top. */
private fun Modifier.underBar(row:HomeRow,tops:Map<HomeRow,Pair<Float,Float>>,shift:()->Float)=graphicsLayer{
 val (top,height)=tops[row]?:return@graphicsLayer
 alpha=underBarAlpha(top+shift(),height);compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha
}.topClip{-((tops[row]?.first?:0f)+shift())}

/** An input's tile: dark glass over the gradient at rest, lighter and nearly solid as it lifts. */
internal val INPUT_GLASS=Tv.Background.copy(alpha=0.38f)
internal val INPUT_GLASS_LIT=Tv.Raised.copy(alpha=0.95f)
internal val INPUT_EDGE=Tv.Foreground.copy(alpha=0.1f)
/** The glass between rest and lifted at [t], mixed per channel: no colour-space conversion in the draw. */
internal fun glassAt(t:Float):androidx.compose.ui.graphics.Color{
 val k=t.coerceIn(0f,1f);fun m(a:Float,b:Float)=a+(b-a)*k
 return androidx.compose.ui.graphics.Color(m(INPUT_GLASS.red,INPUT_GLASS_LIT.red),m(INPUT_GLASS.green,INPUT_GLASS_LIT.green),m(INPUT_GLASS.blue,INPUT_GLASS_LIT.blue),m(INPUT_GLASS.alpha,INPUT_GLASS_LIT.alpha))
}

@Composable
private fun InputTile(i:HomeInput,modifier:Modifier,onFocused:()->Unit,onLongClick:()->Unit,
 anchorId:String,onClick:()->Unit){
 val effects=LocalStartEffects.current
 val frost=LocalHomeFrost.current
 val keep={frost?.anchor==anchorId}
 val softened=frost?.run{Modifier.aroundMenu(keep,outset=28.dp)}?:Modifier
 val shade=LocalRowShade.current
 val p=rememberFocusProgress()
 val ink=if(i.connected)Tv.Foreground else Tv.Foreground.copy(alpha=0.72f)
 // Glass darkened in its own draw, with a hairline edge; only its small contents fade, in a modulated layer. Its status
 // is the dot: green with a signal.
 Box(modifier.size(INPUT_W,INPUT_H).then(softened).tvFocus(onClick,radius=ArtCorner,onFocused=onFocused,onLongClick=onLongClick,kind=FocusLook.TILE,progress=p,holdLook=keep).clip(ArtShape)
  .semantics{contentDescription="${i.label}, ${tr(if(i.connected)"Connected" else "No signal")}"}
  // The edge's stroke is made once per size and inset by half its width, so the clip does not halve it: nothing is
  // allocated as the tile lifts.
  .drawWithCache{
   val w=1.dp.toPx();val edge=androidx.compose.ui.graphics.drawscope.Stroke(w)
   val corner=androidx.compose.ui.geometry.CornerRadius(ArtCorner.cornerPx(this,size)-w/2)
   val inner=androidx.compose.ui.geometry.Size(size.width-w,size.height-w);val at=androidx.compose.ui.geometry.Offset(w/2,w/2)
   onDrawBehind{
    drawRect(shaded(glassAt(p.value*effects()),shade()))
    drawRoundRect(INPUT_EDGE,at,inner,corner,edge)
   }
  }.graphicsLayer{alpha=1f-shade();compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha},
  contentAlignment=Alignment.Center){
  Column(horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(6.dp)){
   SettingIcon(inputIcon(i.type),24.dp,ink)
   // As the apps' names: dim at rest, bright as the tile lifts (it grows and flies with the tile). Read in draw only.
   Txt(i.label,Tv.Row.copy(color=if(BuildConfig.LAUNCHER)Tv.Foreground else ink),if(!BuildConfig.LAUNCHER)Modifier else Modifier.graphicsLayer{alpha=inputLabelAlpha(p.value*effects());compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha})
  }
  if(i.connected)Box(Modifier.align(Alignment.TopEnd).padding(10.dp).size(7.dp).clip(CircleShape).background(Tv.Ok))
 }
}

/**
 * The app's TV banner filling the tile, as Projectivy shows it (a banner carries the app's name); an app with only an
 * icon shows the icon on a tile tinted from it. The name is never on the tile: it shows under it, bright for the focused app.
 */
@Composable
internal fun AppBanner(banners:AppBanners,a:HomeApp,moving:Boolean,modifier:Modifier,onFocused:()->Unit,onLongClick:()->Unit,
 /** The app's notification count; null counts them here. */
 count:Int?=null,
 /** A hidden app shown by Show hidden: dimmed. */
 hidden:Boolean=false,
 /** On the whole item (tile and name): the row's item animation. */
 itemModifier:Modifier=Modifier,
 anchorId:String?=null,loadArt:Boolean=true,primed:BannerArt?=null,onClick:()->Unit){
 val frost=if(anchorId!=null)LocalHomeFrost.current else null
 val keep={frost?.anchor==anchorId}
 val softened=frost?.run{Modifier.aroundMenu(keep,outset=28.dp)}?:Modifier
 val density=LocalDensity.current
 val px=with(density){BANNER_W.roundToPx().coerceAtLeast(1)}
 val key=bannerKey(a,density.density.toBits(),px)
 val art by produceState(primed?:banners.peek(key),key,loadArt,primed){
  // Keep the previous bitmap through a package update or a failed refresh.
  val fresh=primed?:banners.peek(key)?:if(loadArt)withContext(Dispatchers.IO){banners.load(a,density.density.toBits(),px)} else null
  if(fresh!=null)value=fresh
 }
 val v=primed?:art?:banners.peek(key)
 val primedImage=primed!=null
 val fading=animateFloatAsState(if(v==null)0f else 1f,Motion.startFade(reduced=true),label="banner")
 val imageAlpha={if(primedImage)1f else fading.value}
 val effects=LocalStartEffects.current
 val back=v?.tint?.let{androidx.compose.ui.graphics.Color(it)}?:Tv.Raised
 // The name shows under every tile, dim at rest; the focused one is bright, a little bigger and moves down with the
 // grown edge. Its line is always kept, so nothing else moves. All of it is read in the draw and layout phases: focus recomposes nothing.
 val p=rememberFocusProgress()
 val shade=LocalRowShade.current
 val notes=count?:LocalNotices.current.count{it.pkg==a.pkg}
 // Placement only changes when the tile enters or leaves the lifted state.
 val z=remember(p,moving){derivedStateOf{bannerZ(p.value,moving)}}
 Column(itemModifier.layout{m,c->val pl=m.measure(c);layout(pl.width,pl.height){pl.place(0,0,z.value)}}.then(softened),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(APP_LABEL_GAP)){
 // A hidden app is darkened in its own draw, not under an alpha layer: no offscreen buffer per tile, and its badge stays clear.
 val dim=remember(hidden,shade){{hiddenShade(shade(),hidden)}}
 Box(modifier.then(moveLift(moving)).size(BANNER_W,BANNER_H).tvFocus(onClick,radius=ArtCorner,onFocused=onFocused,onLongClick=onLongClick,kind=FocusLook.TILE,progress=p,glow=v?.glow?.let{androidx.compose.ui.graphics.Color(it)},holdLook=if(frost!=null)keep else null).clip(ArtShape).drawBehind{drawRect(shaded(back,dim()))},contentAlignment=Alignment.Center){
  // Drawn, not an Image: a dimmed row darkens the picture in this draw (the banner is decoded at the tile's shape).
  if(v!=null)Box((if(v.banner)Modifier.fillMaxSize() else Modifier.size(ICON)).semantics{contentDescription=a.label}
   .drawBehind{drawImage(v.image,alpha=imageAlpha(),dstSize=androidx.compose.ui.unit.IntSize(size.width.toInt(),size.height.toInt()),colorFilter=shadeFilter(dim()))})
  val labelVisible by remember(primedImage,fading){derivedStateOf{imageAlpha()<1f}}
  if(labelVisible)Txt(a.label,Tv.Caption.copy(color=Tv.Foreground),Modifier.shadeFade(dim).graphicsLayer{alpha=1f-imageAlpha()})
  // The app's Android notifications, counted on its tile.
  if(notes>0)CountBadge(notes,Modifier.align(Alignment.TopEnd).padding(6.dp).shadeFade(dim))
  // Shown by Show hidden apps: a crossed eye in the top start corner says it leaves the row again.
  if(hidden&&BuildConfig.LAUNCHER)Box(Modifier.align(Alignment.TopStart).padding(6.dp).shadeFade(shade).size(22.dp).background(Tv.Background.copy(alpha=0.7f),CircleShape),contentAlignment=Alignment.Center){
   androidx.compose.foundation.Image(androidx.compose.ui.res.painterResource(R.drawable.ic_eye_off),null,Modifier.size(14.dp),colorFilter=androidx.compose.ui.graphics.ColorFilter.tint(Tv.Foreground))
  }
 }
 // Placed above the tile (whose lift places it above its neighbours): the tile's own shadow never greys its name.
 Box(Modifier.zIndex(2f).width(BANNER_W).followLift(p,FocusLook.TILE,BANNER_H)
  .graphicsLayer{val s=labelScale(p.value);scaleX=s;scaleY=s;transformOrigin=androidx.compose.ui.graphics.TransformOrigin(0.5f,0f)}){
  // Every app is named: dim and shadowless at rest, cross-fading to bright over the soft shadow as it lifts.
  val style=Tv.Row.copy(textAlign=androidx.compose.ui.text.style.TextAlign.Center)
  Txt(a.label,style,Modifier.fillMaxWidth().graphicsLayer{alpha=restLabelAlpha(p.value*effects(),shade());compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha})
  StartupText(a.label,style,TextLift,Modifier.fillMaxWidth().graphicsLayer{alpha=p.value*effects();compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha})
 }
 }
}

internal fun bannerZ(lift:Float,moving:Boolean)=if(moving||lift>0f)1f else 0f

/** A resting app name's alpha: dim, and dimmer in a row without focus ([shade]); it hands over to the bright name as [progress] rises. */
internal const val LABEL_REST=0.5f
internal fun restLabelAlpha(progress:Float,shade:Float)=LABEL_REST*(1f-progress.coerceIn(0f,1f))*(1f-shade.coerceIn(0f,1f))
/** An input's name inside its tile: [LABEL_REST] at rest, whole once lifted. */
internal fun inputLabelAlpha(progress:Float)=LABEL_REST+(1f-LABEL_REST)*progress.coerceIn(0f,1f)
/** The focused app name grows with its tile, in the draw phase only. */
internal const val LABEL_SCALE=1.15f
internal fun labelScale(progress:Float)=1f+(LABEL_SCALE-1f)*progress.coerceIn(0f,1f)

@Composable
private fun UnhideTile(modifier:Modifier,onClick:()->Unit){
 val shade=LocalRowShade.current
 Box(modifier.size(BANNER_W,BANNER_H).tvFocus(onClick,radius=ArtCorner).clip(ArtShape).drawBehind{drawRect(shaded(Tv.Raised,shade()))},contentAlignment=Alignment.Center){
  Txt("Show hidden apps",Tv.Caption.copy(color=Tv.Foreground),Modifier.shadeFade(shade))
 }
}

/** Y on a tile opens its menu. X is handled by the launcher's search. */
private fun Modifier.onMenu(open:()->Unit)=onPreviewKeyEvent{e->
 if(e.key!=Key.ButtonY)false else {
  if(e.type==KeyEventType.KeyDown&&e.nativeKeyEvent.repeatCount==0)open()
  true
 }
}

/** How long one step of a move takes: the moved app and its neighbour trade places. */
private const val MOVE_MS=280
/** A moved app's lift over a focused one: higher, bigger, with a deeper shadow, bobbing gently. */
private const val MOVE_SCALE=1.3f
private val MOVE_RISE=10.dp
private val MOVE_BOB=3.dp
private const val BOB_MS=900
private const val HIDDEN_ALPHA=0.4f
/** A hidden app's darkening: it keeps [HIDDEN_ALPHA] of its light, less in a dimmed row ([shade]). */
internal fun hiddenShade(shade:Float,hidden:Boolean)=if(hidden)1f-(1f-shade)*HIDDEN_ALPHA else shade

/**
 * The extra lift of an app being moved, on top of its focus lift: it grows to [MOVE_SCALE], rises with a second, deeper
 * shadow left below it, and bobs; it settles back once put down. Read in the draw phase only; no layers while at rest.
 */
@Composable
private fun moveLift(moving:Boolean):Modifier{
 val ui=LocalTvUi.current
 val effects=LocalStartEffects.current
 val lift=remember{androidx.compose.animation.core.Animatable(0f)};val bob=remember{androidx.compose.animation.core.Animatable(0f)}
 LaunchedEffect(moving){
  // At rest and not moving (every tile as it is composed): no 300 ms of empty frames.
  if(!moving&&lift.value==0f&&bob.value==0f)return@LaunchedEffect
  launch{lift.animateTo(if(moving)1f else 0f,Motion.peer())}
  if(moving&&!ui.reduced)bob.animateTo(1f,androidx.compose.animation.core.infiniteRepeatable(androidx.compose.animation.core.tween(BOB_MS,easing=androidx.compose.animation.core.FastOutSlowInEasing),androidx.compose.animation.core.RepeatMode.Reverse))
  else bob.animateTo(0f,Motion.peer())
 }
 val active by remember{androidx.compose.runtime.derivedStateOf{lift.value>0f}}
 if(!active)return Modifier
 val extra=MOVE_SCALE/FocusLook.TILE.scale-1f
 return Modifier.graphicsLayer{val s=1f+extra*lift.value;scaleX=s;scaleY=s}
  .liftShadow(ArtCorner,narrow=BuildConfig.LAUNCHER,strength=effects){lift.value}
  .graphicsLayer{translationY=-(MOVE_RISE.toPx()*lift.value+MOVE_BOB.toPx()*bob.value)}
}


// Home owns the header's lifetime so its first and last composition stay off the row shift's frames.
internal val LocalGamesHeader=androidx.compose.runtime.staticCompositionLocalOf<androidx.compose.runtime.State<Boolean>>{mutableStateOf(true)}

internal suspend fun stageGamesHeader(games:Boolean,shown:Boolean,frame:suspend()->Unit,header:(Boolean)->Unit,shift:suspend()->Unit){
 if(games&&!shown){header(true);frame();frame()}
 shift()
 if(!games&&shown){frame();frame();header(false)}
}
