package app.mygs.receiver.tv

import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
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
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onPlaced
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.collectLatest
import app.mygs.core.start.StartLog
import app.mygs.core.art.*
import app.mygs.core.library.*
import app.mygs.ui.*
import app.mygs.ui.LogosAround

/** A cover's width: what the row of covers decodes. */
private val TILE_WIDTH=106.dp

/** The Library's games in their order, as the screen shows them now. */
internal fun libraryGames(model:LibraryModel)=libraryShown(model).map{it.game}
internal fun libraryShown(model:LibraryModel)=
 shelf(model.titles,libraryFilters.inEffect(model.titles){model.host(it)!=null},{!model.offline(it)},model::jobs,{model.host(it)?.name},model.playFirst,model::online)
private fun wakeHost(model:LibraryModel)=libraryFilters.host.takeIf{model.offline(it)&&model.canWake(it)}
/** The width a tile's cover is decoded at. */
fun coverPx(density:androidx.compose.ui.unit.Density)=with(density){TILE_WIDTH.roundToPx()}

/** The first tab: the games as a Shelf, in MyGS Launcher under the rows of inputs and apps ([HomeRows]). */
@Composable
fun LibraryScreen(app:TvApp){
 app.homeLists?.let{HomeRows(app,it)}?:GamesPage(app)
}

/** MyGS TV's Library: the Games row of the Launcher's Home as it stands there with focus, and nothing above it. */
@Composable
private fun GamesPage(app:TvApp){
 val header=remember{mutableStateOf(true)}
 androidx.compose.runtime.CompositionLocalProvider(LocalGamesHeader provides header){
  Box(rememberHomeDrawn(app).fillMaxSize().startRise(app.ui.reduced){app.launcherReveal.games.value}){LibraryBody(app)}
 }
}

/** The Library: MyGS TV's whole page ([GamesPage]); MyGS Launcher's Games row on Home. */
@Composable
internal fun LibraryBody(app:TvApp){
 val model=app.model;val nav=app.nav
 val titles=model.titles
 val primary={nav.homeRow==HomeRow.GAMES}
 if(app.snapshotReady)StartLog.once("library","titles=${titles.size}")
 if(model.views.isEmpty())return Empty("No hosts in the group","Devices",active=primary){nav.home(Tab.DEVICES)}
 val wakeHost=wakeHost(model)
 if(wakeHost!=null)return Column(Modifier.padding(20.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){
  Txt(model.host(wakeHost)?.name.orEmpty(),Tv.PageTitle)
  InfoRow("Wake",model.wakeStatus[wakeHost].orEmpty(),Modifier.remembered("offline-library",wakeHost,first=true,active=primary)){model.wakeHost(wakeHost)}
  InfoRow("All hosts",""){libraryFilters=Filters()}
 }
 if(titles.isEmpty()){
  if(model.views.any{it.status==HostStatus.CHECKING}&&!app.gamesKnown())return Box(Modifier.fillMaxSize(),Alignment.Center){Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){Spinner();Txt("Looking for games",Tv.ScreenTitle)}}
  return Empty(if(model.views.any{it.status==HostStatus.ONLINE})"No games yet" else "No games on your hosts","Devices",active=primary){nav.home(Tab.DEVICES)}
 }
 val pxWidth=coverPx(LocalDensity.current)
 val shelf=app.libraryShelf?:return
 val filters=shelf.filters;val tiles=shelf.tiles
 val views=model.views
 val density=LocalDensity.current
 val swap=remember{androidx.compose.animation.core.Animatable(1f)}
 // Keep the fade across empty and populated results, including Reset from the empty state.
 LaunchedEffect(Unit){snapshotFlow{nav.filterAsk}.filterNotNull().collectLatest{ask->
  if(!app.ui.reduced)swap.animateTo(0f,Motion.micro())
  libraryFilters=ask.next;nav.filterAsk=null
  withFrameNanos{}
  swap.animateTo(1f,if(app.ui.reduced)Motion.micro() else Motion.peer())
 }}
 val games=remember(tiles){tiles.map{it.game}}
 androidx.compose.runtime.DisposableEffect(nav,games){
  nav.backdropShelf=games
  onDispose{nav.backdropShelf=emptyList()}
 }
 CoverPriority(app,games,views,pxWidth)
 // The logos of the focused game and those beside it are ready before focus reaches them, each title's as its page picks it.
 val logos=remember(tiles){tiles.map{s->s.title.copies.firstOrNull{it.hasLogo}?:s.game}}
 LogosAround(app.art,logos,app.ui.post){nav.backdrop?.let{b->tiles.indexOfFirst{s->s.title.copies.any{it.hostId==b.hostId&&it.id==b.id}}}?:-1}
 // The last game leaves the shelf, and its background with it.
 LaunchedEffect(tiles.isEmpty()){if(tiles.isEmpty())nav.backdrop=null}
 Box(Modifier.fillMaxSize()){
  if(tiles.isEmpty())NoTiles(app,filters,primary,Modifier.swapIn(swap,density)){nav.filterAsk=FilterAsk(Filters())}
  else ShelfScreen(app,tiles,pxWidth,swap)
  // A game that ended while its cover is filtered out: its note and the host's question still show.
  HiddenEnded(app,remember(tiles){tiles.mapTo(HashSet()){it.title.key}})
 }
}

internal fun emptyOwnsFocus(placed:Boolean,active:Boolean,overlay:Boolean,hidden:Boolean)=placed&&active&&!overlay&&!hidden

/** Nothing passes the filters: one line and the way out. */
@Composable
private fun NoTiles(app:TvApp,f:Filters,active:()->Boolean,modifier:Modifier,reset:()->Unit){
 val nav=app.nav
 val hidden=LocalPageHidden.current
 val button=f!=Filters()
 val focus=remember{FocusRequester()}
 var placed by remember{mutableStateOf(false)}
 val takeFocus=remember(button){
  {runCatching{focus.requestFocus()}.getOrDefault(false)}
 }
 DisposableEffect(button){
  nav.focusShelf=takeFocus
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
 val up=nav::aboveGames
 // MyGS TV: nothing above the games, so B leaves.
 val back=remember{{if(HOME_APP)up();HOME_APP}}
 Box(modifier.fillMaxSize().onPlaced{placed=true}){
  Column(Modifier.fillMaxSize(),verticalArrangement=Arrangement.Center,horizontalAlignment=Alignment.CenterHorizontally){
   Txt(f.emptyLine(),Tv.ItemTitle)
   if(button){
    Spacer(Modifier.height(18.dp))
    TvButton("Reset",reset,
     Modifier.focusRequester(focus).remembered("library","empty",first=true,active=active)
      .onFocusChanged{if(it.isFocused)nav.onBack=back},glyph=Glyph.CLOSE)
   }
  }
  if(!button){
   val tools=rememberToolsMorph{true}
   val choices=remember{gamesTools(app){takeFocus()}}
   RowTools(app,choices,tools,Modifier.align(Alignment.CenterStart).padding(start=SHELF_INFO_START),up,focus)
  }
 }
 DisposableEffect(Unit){onDispose{if(nav.onBack===back)nav.onBack=null}}
}

/** The next screen of covers in the direction the viewport moved. */
internal fun nextCoverPage(first:Int,last:Int,page:Int,total:Int,forward:Boolean):IntRange=
 if(forward)(last+1) until minOf(last+1+page,total) else maxOf(0,first-page) until first

@Composable
private fun CoverPriority(app:TvApp,games:List<Game>,views:List<HostView>,px:Int){
 val online=views.filter{it.status==HostStatus.ONLINE}.map{it.host.id}
 val page=SHELF_AHEAD
 val nav=app.nav
 var nearby by remember(games,px){mutableStateOf(emptyList<Game>())}
 PreloadNearby(app.art,nearby,ArtKind.COVER,px,app.ui.post)
 LaunchedEffect(online){app.art.warm(emptyList(),px)}
 val hidden=LocalPageHidden.current
 LaunchedEffect(games,online,px,hidden){
  var previous=0
  var forward=true
  androidx.compose.runtime.snapshotFlow{
   if(hidden())return@snapshotFlow null to null
   val range=nav.libraryShelf.layoutInfo.visibleItemsInfo.map{it.index}
   range.minOrNull() to range.maxOrNull()
  }.collectLatest{(first,last)->
   if(first==null||last==null){nearby=emptyList();return@collectLatest}
   if(first!=previous)forward=first>previous
   previous=first
   val next=nextCoverPage(first,last,page,games.size,forward).mapNotNull(games::getOrNull)
    .let{if(forward)it else it.asReversed()}
   nearby=next
  }
 }
}

/** How much a focused cover grows. */
internal const val TILE_GROW=0.16f

/** One game's cover on the Shelf; A runs [onClick]. */
@Composable
internal fun Tile(app:TvApp,s:Shown,px:Int,modifier:Modifier,onFocused:()->Unit,look:Boolean=true,kind:FocusLook=FocusLook.AUTO,holdLook:(()->Boolean)?=null,onClick:()->Unit){
 // A tile at rest is one cached layer: a focus move over the row then draws about 18 stored textures instead of every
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
  CoverFace(app.art,s.title,s.game,s.job,s.offline,px,app.ui.post,CoverSizes.TV,
   arrival=Motion.startReveal<Float>(app.ui.reduced),onCoverDrawn={
    if(!report[0]&&!hidden()){report[0]=true;StartLog.once("games")}
   },skeletonUntilDecoded=true,onDecoded=app.launcherReveal::artArrived,stillRing=false,setup=s.needsSetup,decoration={NewMark(s)})
 }
}

/**
 * The host's New mark, a small accent pill at the cover's top start corner. Not over the Playing, Offline,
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
 androidx.compose.runtime.key(game?.let{it.hostId to it.id}){
  TitleArt(app.art,game,app.ui.post,modifier,alignment,LOGO_AREA,fade&&!app.ui.reduced,nameLate){Txt(it,Tv.PageTitle,maxLines=2)}
 }
}
/**
 * A logo's area in units of its box's most height squared: Portal 2 (3.35 wide per high) keeps about its size from before
 * balancing in the Shelf's 108 dp box.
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
