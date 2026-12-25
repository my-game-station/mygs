package app.mygs.receiver.tv

import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onPlaced
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.collectLatest
import app.mygs.core.start.StartLog
import app.mygs.core.art.*
import app.mygs.core.library.*
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig
import app.mygs.ui.LogosAround

/**
 * Seven covers a row, 106 dp wide on a 960 dp screen: a tenth smaller than the six of 118 dp.
 * 7 × 106 + 6 × [TILE_GAP] fill the 856 dp inside the same 28 dp side margins.
 */
private const val COLUMNS=7
private val TILE_WIDTH=106.dp
private val TILE_GAP=19.dp

/** The games of the Library's first page as the app opens on it: [ArtCache.preload] decodes their covers before the tiles are composed. */
fun firstPage(model:LibraryModel):List<Game> =libraryPage(model,0)
/** The games of the Library's page from tile [first]: three rows. */
fun libraryPage(model:LibraryModel,first:Int):List<Game> =libraryGames(model).drop(first).take(COLUMNS*3)
/** The Library's games in their order, as the screen shows them now. */
internal fun libraryGames(model:LibraryModel)=libraryShown(model).map{it.game}
internal fun libraryShown(model:LibraryModel)=
 shelf(search(model.titles,libraryQuery),libraryFilters.inEffect(model.titles){model.host(it)!=null},{!model.offline(it)},model::jobs,{model.host(it)?.name},model.playFirst,model::online)
/** The Library's search by name ([search]), typed in the tab bar's Search; kept while the app runs, as [libraryFilters]. */
var libraryQuery by mutableStateOf("")
/** The tab bar offers search while there are games and the Library is not the wake screen of an offline host. */
fun hasLibrarySearch(model:LibraryModel)=model.titles.isNotEmpty()&&wakeHost(model)==null
private fun wakeHost(model:LibraryModel)=libraryFilters.host.takeIf{model.offline(it)&&model.canWake(it)}
/** The width a tile's cover is decoded at. */
fun coverPx(density:androidx.compose.ui.unit.Density)=with(density){TILE_WIDTH.roundToPx()}

/** MyGS TV's Library; MyGS Launcher's Home, one page of rows whose Games row is this same Library as a Shelf ([HomeRows]). */
@Composable
fun LibraryScreen(app:TvApp){
 if(!BuildConfig.LAUNCHER)return LibraryBody(app)
 HomeRows(app,checkNotNull(app.homeLists))
}

internal fun firstLibraryCovers(tiles:List<Shown>,onShelf:Boolean)=tiles.take(if(onShelf)SHELF_AHEAD else COLUMNS*3).map{it.game}

/** The Library: MyGS TV's whole page; MyGS Launcher's Games row on Home. */
@Composable
internal fun LibraryBody(app:TvApp){
 val model=app.model;val nav=app.nav
 val titles=model.titles
 val primary={app.homeLists==null||nav.homeRow==HomeRow.GAMES}
 if(app.snapshotReady)StartLog.once("library","titles=${titles.size}")
 if(model.views.isEmpty())return Empty("No hosts in the group","Devices",active=primary){nav.home(Tab.DEVICES)}
 val wakeHost=wakeHost(model)
 if(wakeHost!=null)return Column(Modifier.padding(20.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){
  Txt(model.host(wakeHost)?.name.orEmpty(),Tv.PageTitle)
  InfoRow("Wake",model.wakeStatus[wakeHost].orEmpty(),Modifier.remembered("offline-library",wakeHost,first=true,active=primary)){model.wakeHost(wakeHost)}
  InfoRow("All hosts",""){libraryFilters=Filters()}
 }
 if(titles.isEmpty()){
  if(model.views.any{it.status==HostStatus.CHECKING}&&!(app.homeLists!=null&&app.gamesKnown()))return Box(Modifier.fillMaxSize(),Alignment.Center){Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){Spinner();Txt("Looking for games",Tv.ScreenTitle)}}
  return Empty(if(model.views.any{it.status==HostStatus.ONLINE})"No games yet" else "No games on your hosts","Devices",active=primary){nav.home(Tab.DEVICES)}
 }
 val pxWidth=coverPx(LocalDensity.current)
 val shelf=app.libraryShelf?:return
 val filters=shelf.filters;val query=shelf.input.query;val tiles=shelf.tiles
 val views=model.views
 val onShelf=BuildConfig.LAUNCHER||app.ui.settings.libraryLayout=="shelf"
 val density=LocalDensity.current
 val swap=remember{androidx.compose.animation.core.Animatable(1f)}
 // Keep the fade across empty and populated results, including Reset from the empty state.
 LaunchedEffect(onShelf){if(onShelf)snapshotFlow{nav.filterAsk}.filterNotNull().collectLatest{ask->
  if(!app.ui.reduced)swap.animateTo(0f,Motion.micro())
  libraryFilters=ask.next;nav.filterAsk=null
  withFrameNanos{}
  swap.animateTo(1f,if(app.ui.reduced)Motion.micro() else Motion.peer())
 }}
 val games=remember(tiles){tiles.map{it.game}}
 if(BuildConfig.LAUNCHER)androidx.compose.runtime.DisposableEffect(nav,games){
  nav.backdropShelf=games
  onDispose{nav.backdropShelf=emptyList()}
 }
 CoverPriority(app,games,views,pxWidth,onShelf)
 // The logos of the focused game and those beside it are ready before focus reaches them, each title's as its page picks it.
 val logos=remember(tiles,onShelf){tiles.map{s->if(onShelf)s.title.copies.firstOrNull{it.hasLogo}?:s.game else s.game}}
 LogosAround(app.art,logos,app.ui.post){nav.backdrop?.let{b->tiles.indexOfFirst{s->s.title.copies.any{it.hostId==b.hostId&&it.id==b.id}}}?:-1}
 // Each tile's requester by game key.
 val requesters=remember{HashMap<String,FocusRequester>()}
 fun requester(key:String)=requesters.getOrPut(key){FocusRequester()}
 val scope=rememberCoroutineScope()
 // The last game leaves the shelf, and its background with it.
 LaunchedEffect(tiles.isEmpty()){if(tiles.isEmpty())nav.backdrop=null}
 Box(Modifier.fillMaxSize()){
  if(tiles.isEmpty())NoTiles(app,filters,query,primary,if(onShelf)Modifier.swapIn(swap,density) else Modifier,
   {if(onShelf)nav.filterAsk=FilterAsk(Filters()) else{libraryFilters=Filters();nav.libraryGrid.requestScrollToItem(0)}},{libraryQuery=""})
  else if(onShelf)ShelfScreen(app,tiles,pxWidth,swap)
  else LazyVerticalGrid(GridCells.Fixed(COLUMNS),Modifier.fillMaxSize(),state=nav.libraryGrid,
   // Room for the grown tile and its ring at the top and sides; rows run on past the screen's bottom edge.
   // Up from the first row leaves the grid for the tab bar, which gives it to the active tab.
   // The first row starts below the logo art at the top right; a little of the third shows.
   contentPadding=PaddingValues(top=72.dp,bottom=24.dp,start=28.dp,end=28.dp),
   horizontalArrangement=Arrangement.spacedBy(TILE_GAP),verticalArrangement=Arrangement.spacedBy(24.dp)){
   itemsIndexed(tiles,key={_,s->s.title.key}){index,s->
    // Right and Left at a row's edge go on to the next or previous row, brought just in first when it is off screen.
    val wrap=Modifier.wrapRows(index,tiles.size,COLUMNS){t->
     scope.launch{nav.libraryGrid.edgeInRow(index,t);runCatching{requester(tiles[t].title.key).requestFocus()}}
    }
    val game=s.game
    Tile(app,s,pxWidth,Modifier.remembered("library",s.title.key,first=index==0).focusRequester(requester(s.title.key)).then(wrap),onFocused={nav.backdrop=game})
   }
  }
  // A game that ended while its cover is filtered out: its note and the host's question still show.
  if(onShelf)HiddenEnded(app,remember(tiles){tiles.mapTo(HashSet()){it.title.key}})
 }
}

internal fun emptyOwnsFocus(placed:Boolean,active:Boolean,overlay:Boolean,hidden:Boolean)=placed&&active&&!overlay&&!hidden

/** Nothing passes the search or the filters: one line and the way out. */
@Composable
private fun NoTiles(app:TvApp,f:Filters,query:String,active:()->Boolean,modifier:Modifier,reset:()->Unit,clear:()->Unit){
 val nav=app.nav
 val launcher=BuildConfig.LAUNCHER
 val hidden=LocalPageHidden.current
 val line=if(query.isNotBlank())"No games named \"${query.trim()}\"" else f.emptyLine()
 val button=query.isNotBlank()||f!=Filters()
 val focus=remember{FocusRequester()}
 var placed by remember{mutableStateOf(false)}
 val takeFocus=remember(button){
  {runCatching{(if(button||launcher)focus else nav.tabFocus.getValue(Tab.LIBRARY)).requestFocus()}.getOrDefault(false)}
 }
 DisposableEffect(button){
  if(launcher)nav.focusShelf=takeFocus
  onDispose{if(nav.focusShelf===takeFocus)nav.focusShelf=null}
 }
 LaunchedEffect(button){snapshotFlow{emptyOwnsFocus(placed,active(),nav.overlayOpen||nav.layer!=null,hidden())}.collectLatest{want->
  if(want){
   nav.focus.remove("shelf")
   if(!leftOnBar(nav.inTabs,app.ui.lastMoveAt))repeat(10){
    withFrameNanos{}
    if(takeFocus())return@collectLatest
   }
  }
 }}
 val toApps={nav.homeRow=HomeRow.APPS}
 val back=remember{{toApps();true}}
 Box(modifier.fillMaxSize().onPlaced{placed=true}){
  Column(Modifier.fillMaxSize(),verticalArrangement=Arrangement.Center,horizontalAlignment=Alignment.CenterHorizontally){
   Txt(line,Tv.ItemTitle)
   if(button){
    Spacer(Modifier.height(18.dp))
    TvButton(if(query.isNotBlank())"Clear search" else "Reset",if(query.isNotBlank())clear else reset,
     Modifier.focusRequester(focus).remembered("library","empty",first=true,active=active)
      .onFocusChanged{if(it.isFocused&&launcher)nav.onBack=back},glyph=Glyph.CLOSE)
   }
  }
  if(launcher&&!button){
   val tools=rememberToolsMorph{true}
   val choices=remember{gamesTools(app){takeFocus()}}
   RowTools(app,choices,tools,Modifier.align(Alignment.CenterStart).padding(start=SHELF_INFO_START),toApps,focus)
  }
 }
 DisposableEffect(Unit){onDispose{if(nav.onBack===back)nav.onBack=null}}
}

/** The next screen of covers in the direction the viewport moved. */
internal fun nextCoverPage(first:Int,last:Int,page:Int,total:Int,forward:Boolean):IntRange=
 if(forward)(last+1) until minOf(last+1+page,total) else maxOf(0,first-page) until first

@Composable
private fun CoverPriority(app:TvApp,games:List<Game>,views:List<HostView>,px:Int,onShelf:Boolean){
 val online=views.filter{it.status==HostStatus.ONLINE}.map{it.host.id}
 val page=if(onShelf)SHELF_AHEAD else COLUMNS*2
 val nav=app.nav
 val launcher=BuildConfig.LAUNCHER
 var nearby by remember(games,px){mutableStateOf(emptyList<Game>())}
 if(launcher){
  PreloadNearby(app.art,nearby,ArtKind.COVER,px,app.ui.post)
  LaunchedEffect(online){app.art.warm(emptyList(),px)}
 }
 val hidden=LocalPageHidden.current
 LaunchedEffect(games,online,px,onShelf,hidden){
  var previous=0
  var forward=true
  androidx.compose.runtime.snapshotFlow{
   if(launcher&&hidden())return@snapshotFlow Triple(null,null,false)
   val range=if(onShelf)nav.libraryShelf.layoutInfo.visibleItemsInfo.map{it.index}
     else nav.libraryGrid.layoutInfo.visibleItemsInfo.map{it.index}
   Triple(range.minOrNull(),range.maxOrNull(),if(onShelf)nav.libraryShelf.isScrollInProgress else nav.libraryGrid.isScrollInProgress)
  }.collectLatest{(first,last,scrolling)->
   if(first==null||last==null){nearby=emptyList();return@collectLatest}
   if(first!=previous)forward=first>previous
   previous=first
   val next=nextCoverPage(first,last,page,games.size,forward).mapNotNull(games::getOrNull)
    .let{if(forward)it else it.asReversed()}
   if(launcher)nearby=next
   else{
    app.art.preload(next,ArtKind.COVER,px,app.ui.post)
    app.art.warm(next,px)
    if(!scrolling){
     kotlinx.coroutines.delay(Motion.DRILL.toLong())
     app.art.warm(games,px)
    }
   }
  }
 }
}

/** How much a focused cover grows. */
internal const val TILE_GROW=0.16f

/** One game's cover in the grid or on the Shelf; A runs [onClick], by default its game page. */
@Composable
internal fun Tile(app:TvApp,s:Shown,px:Int,modifier:Modifier,onFocused:()->Unit,look:Boolean=true,newMark:Boolean=false,kind:FocusLook=FocusLook.AUTO,holdLook:(()->Boolean)?=null,onClick:()->Unit={app.nav.go(Route.Game(s.title.key))}){
 // A tile at rest is one cached layer: a focus move over the grid then draws about 18 stored textures instead of every
 // tile's picture, chips and shadowed text again (the TV's render thread was the frame limit). The focused tile draws
 // directly, so it stays sharp while it is grown.
 var focused by remember{mutableStateOf(false)}
 // A game playing on any device of the group breathes a green ring, outside the cached layer so only the ring redraws.
 val playing=s.game.isPlaying
 Box(modifier.aspectRatio(2f/3f).onFocusChanged{focused=it.isFocused}.tvFocus(onClick,radius=ArtCorner,onFocused=onFocused,grow=TILE_GROW,look=look,kind=kind,holdLook=holdLook)
  .then(if(playing)Modifier.playingRing(ArtCorner,app.ui.reduced) else Modifier)
  .graphicsLayer{compositingStrategy=if(focused||holdLook?.invoke()==true)CompositingStrategy.Auto else CompositingStrategy.Offscreen}
  .clip(ArtShape).background(Tv.Surface)){
  val hidden=LocalPageHidden.current
  val report=remember{booleanArrayOf(false)}
  val launcher=app.homeLists!=null
  CoverFace(app.art,s.title,s.game,s.job,s.offline,px,app.ui.post,CoverSizes.TV,
   arrival=Motion.startReveal<Float>(app.ui.reduced).takeIf{launcher},onCoverDrawn={
    if(!report[0]&&!hidden()){report[0]=true;StartLog.once("games")}
   },skeletonUntilDecoded=launcher,onDecoded=app.launcherReveal?.let{it::artArrived},stillRing=false,setup=s.needsSetup,decoration={if(newMark&&launcher)NewMark(s)})
  if(newMark&&!launcher)NewMark(s)
 }
}

/**
 * MyGS Launcher: the host's New mark, a small accent pill at the cover's top start corner. Not over the Playing, Offline,
 * setup or job tag that corner already holds.
 */
@Composable
internal fun androidx.compose.foundation.layout.BoxScope.NewMark(s:Shown){
 if(!s.title.isNew||s.game.isPlaying||s.job!=null||s.offline||s.needsSetup)return
 Txt(tr("New"),Tv.Caption.copy(color=Tv.OnAccent,fontWeight=androidx.compose.ui.text.font.FontWeight.Bold),
  Modifier.align(Alignment.TopStart).padding(6.dp).clip(androidx.compose.foundation.shape.CircleShape).background(Tv.Accent).padding(horizontal=8.dp,vertical=2.dp))
}

/**
 * The game's logo art (its styled title), else its name, at [alignment] in [modifier]'s box; the box's most height and
 * width bound the logo, which is drawn with the same area as every other logo ([LOGO_AREA]), its host's halo round it.
 */
@Composable
fun TitleArt(app:TvApp,game:Game?,modifier:Modifier,alignment:Alignment=Alignment.Center,fade:Boolean=false,nameLate:Boolean=false){
 // A new selection starts with an empty logo box while its own art loads.
 androidx.compose.runtime.key(if(app.homeLists!=null)game?.let{it.hostId to it.id} else null){
  TitleArt(app.art,game,app.ui.post,modifier,alignment,LOGO_AREA,fade&&!app.ui.reduced,nameLate){Txt(it,Tv.PageTitle,maxLines=2)}
 }
}
/**
 * A logo's area in units of its box's most height squared: Portal 2 (3.35 wide per high) keeps about its size from before
 * balancing in the Shelf's 108 dp box (72 dp before; MyGS Launcher's is [SHELF_LOGO]), the game page's 144 (96) and the Grid's 56 (44).
 */
internal const val LOGO_AREA=1.7f

/** One short line and the one useful action (docs/design.md section 7). */
@Composable
fun Empty(line:String,action:String,active:()->Boolean={true},onClick:()->Unit){
 Column(Modifier.fillMaxSize(),verticalArrangement=Arrangement.Center,horizontalAlignment=Alignment.CenterHorizontally){
  Txt(line,Tv.ItemTitle)
  Spacer(Modifier.height(18.dp))
  TvButton(action,onClick,Modifier.remembered("empty:$line","action",first=true,active=active),ButtonKind.PRIMARY,Glyph.PLUS)
 }
}
