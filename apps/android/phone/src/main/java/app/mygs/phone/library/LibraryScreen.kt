package app.mygs.phone.library

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.ArtShape
import app.mygs.ui.ArtCorner
import app.mygs.ui.playingRing
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.remember
import app.mygs.phone.Motion
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.getValue
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mygs.core.library.*
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.Route
import app.mygs.phone.phoneFocus
import app.mygs.phone.EntryFocus
import app.mygs.phone.settle
import app.mygs.phone.tryFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.RING_ROOM
import kotlin.math.ceil
import app.mygs.ui.CoverFace
import app.mygs.ui.CoverSizes
import app.mygs.ui.Cue
import app.mygs.phone.PhoneLook
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.layout
import androidx.compose.ui.text.style.TextAlign
import app.mygs.phone.LocalUpright
import app.mygs.ui.LogosAround
import app.mygs.phone.PhoneNav
import app.mygs.ui.DecodeAhead
import app.mygs.ui.TitleArt

/**
 * One library across hosts, as on the TV (FEATURES.md 13b): Grid upright and Shelf sideways, always.
 * The top bar's search narrows it by name.
 */
@Composable
fun LibraryScreen(app:PhoneApp){
 val model=app.model
 val titles=model.titles
 if(model.views.isEmpty())return Empty("No host paired","Devices"){app.go(Route.Devices)}
 val wakeHost=libraryFilters.host.takeIf{model.offline(it)&&model.canWake(it)}
 if(wakeHost!=null)return Column(Modifier.fillMaxSize(),verticalArrangement=Arrangement.Center,horizontalAlignment=Alignment.CenterHorizontally){
  BasicText(model.wakeStatus[wakeHost]?:"${model.host(wakeHost)?.name.orEmpty()} is offline",style=Phone.Row)
  EmptyAction("Wake"){model.wakeHost(wakeHost)}
  EmptyAction("All hosts"){libraryFilters=Filters()}
 }
 if(titles.isEmpty()){
  // Also while a first answer is still being sorted.
  if(model.titlesPending||model.views.any{it.status==HostStatus.CHECKING})return Box(Modifier.fillMaxSize(),Alignment.Center){BasicText("Looking for games",style=Phone.ScreenTitle)}
  return Empty(if(model.views.any{it.status==HostStatus.ONLINE})"No games yet" else "No games on your hosts","Devices"){app.go(Route.Devices)}
 }
 // With one host paired the Host row is gone, so a host picked earlier no longer narrows the shelf.
 val filters=libraryFilters.inEffect(titles){model.views.size>1&&model.host(it)!=null}
 // A poll that changes nothing leaves views as they were, so the shelf is not worked out again.
 val views=model.views
 val query=app.query
 val playFirst=model.playFirst
 val tiles=rememberShelf(titles,filters,views,query,playFirst){
  shelf(search(titles,query),filters,{!model.offline(it)},model::jobs,{model.host(it)?.name},playFirst,model::online)
 }
 // The covers further down are downloaded to their files in the background; again when a host comes online. Only once
 // the tile width is known: the kind follows it, and a full-size pass first would download every cover twice.
 val online=views.filter{it.status==HostStatus.ONLINE}.map{it.host.id}
 LaunchedEffect(tiles,online,app.tilePx){if(app.tilePx>0)app.art.warm(tiles.map{it.game},app.tilePx)}
 val upright=LocalUpright.current
 if(tiles.isNotEmpty())app.keepPlace(tiles,upright)
 // The chosen (or, on the Grid, focused) game lies behind the launcher; only while Library is on top, so a game page fading in keeps its own.
 val shownGame=chosenOf(tiles,app.chosen)?.game
 SideEffect{if(shownGame!=null&&app.nav.top==Route.Library)app.backdrop=shownGame}
 // The logos and halos beside the chosen game are ready before a move reaches them (each title's logo as GameTitle picks it).
 val logos=remember(tiles){tiles.map{s->s.title.copies.firstOrNull{it.hasLogo}?:s.game}}
 LogosAround(app.art,logos,app.post){tiles.indexOf(chosenOf(tiles,app.chosen))}
 // X on a controller opens Filter & sort, as on the desktop. Y opens the chosen game's page with More.
 Box(Modifier.fillMaxSize().imePadding().onPreviewKeyEvent{
  when{
   it.key==Key.ButtonX->{if(it.type==KeyEventType.KeyUp){app.cue(Cue.CONFIRM);if(!app.filterOpen)app.filterByChip=false;app.filterOpen=!app.filterOpen};true}
   it.key==Key.ButtonY&&!app.filterOpen->{if(it.type==KeyEventType.KeyUp)chosenOf(tiles,app.chosen)?.let{s->app.cue(Cue.CONFIRM);app.open(s);app.nav.gameSheet=PhoneNav.PANEL};true}
   else->false
  }
 }){
  when {
   tiles.isEmpty()->NoTiles(app,filters,query)
   upright->GridLayout(app,tiles)
   else->ShelfLayout(app,tiles)
  }
  FilterSheet(app,filters,titles,tiles.size)
 }
 // Filter & sort closing gives a controller's focus back to what opened it: the Filter chip, or the cover X was pressed on.
 val keyboard=LocalInputModeManager.current.inputMode==InputMode.Keyboard
 val wasOpen=remember{booleanArrayOf(app.filterOpen)}
 LaunchedEffect(app.filterOpen){
  val closed=wasOpen[0]&&!app.filterOpen;wasOpen[0]=app.filterOpen
  if(closed&&keyboard)app.settle(false){if(app.filterByChip)app.filterChip.tryFocus() else app.enter()}
 }
}

/**
 * Focus for the tile at [index] when a layout opens (the Library tab, or Back from a game page),
 * so a controller starts on a game (docs/design.md: every screen opens on its main action), and the screen's entry
 * item for the root rule ([EntryFocus]). Only in keyboard input mode: a touch user sees no glow. [reveal] scrolls the
 * tile into view first.
 */
@Composable
fun entryFocus(index:Int,reveal:suspend (Int)->Unit):FocusRequester {
 val req=remember{FocusRequester()}
 val keyboard=LocalInputModeManager.current.inputMode==InputMode.Keyboard
 LaunchedEffect(Unit){if(keyboard&&index>=0)reveal(index)}
 EntryFocus(req)
 return req
}

/**
 * A turn keeps the place in the Library, though the Grid and the Shelf each have their own list. To the Shelf goes the
 * chosen game while the Grid shows it, else the first cover the Grid shows whole; the Grid scrolls to the Shelf's game
 * unless it is in view there.
 */
private fun PhoneApp.keepPlace(tiles:List<Shown>,upright:Boolean){
 if(libraryUpright==upright)return
 val turned=libraryUpright!=null;libraryUpright=upright
 if(!turned)return
 val seen=libraryGrid.layoutInfo.visibleItemsInfo
 if(upright){
  val i=tiles.indexOfFirst{it.title.key==chosen}
  if(i>=0&&seen.none{it.key==chosen})libraryGrid.requestScrollToItem(i)
 }else{
  if(seen.none{it.key==chosen})(seen.firstOrNull{it.offset.y>=0}?:seen.firstOrNull())?.let{chosen=it.key as String}
  val i=tiles.indexOfFirst{it.title.key==chosen}
  if(i>=0)libraryRow.requestScrollToItem(i)
 }
}

/** The covers a page may show, for [libraryPage]. */
private const val PAGE_COVERS=18
/** The games of the Library's page from tile [first], as the app opens on it: [PhoneActivity] decodes their covers before the tiles are composed. */
fun libraryPage(model:LibraryModel,first:Int=0):List<Game> =
 shelf(model.titles,libraryFilters.inEffect(model.titles){model.views.size>1&&model.host(it)!=null},{!model.offline(it)},model::jobs,{model.host(it)?.name},model.playFirst,model::online).drop(first).take(PAGE_COVERS).map{it.game}

/**
 * The kept covers [w] wide after the last one on screen ([last]) are decoded before they scroll in ([DecodeAhead]);
 * the width is kept for the next start's first page ([PhoneApp.tilePx]).
 */
@Composable
internal fun CoversAhead(app:PhoneApp,tiles:List<Shown>,w:Dp,count:Int,last:()->Int){
 val px=with(LocalDensity.current){w.roundToPx()}
 val games=remember(tiles){tiles.map{it.game}}
 LaunchedEffect(px){app.tilePx=px}
 DecodeAhead(app.art,games,px,count,app.post,last)
}

/** The tile the Shelf shows: the chosen one while it is still on the shelf, else the first. */
fun chosenOf(tiles:List<Shown>,key:String):Shown? = tiles.firstOrNull{it.title.key==key}?:tiles.firstOrNull()

/** Opens a game page. */
fun PhoneApp.open(s:Shown)=go(Route.Game(s.title.key))

/**
 * A cover [width] wide at 2:3. A tap or A runs [onClick]; [onFocus] runs when a controller moves
 * focus onto it. [chosen] marks the one the Shelf shows with the focus look.
 */
@Composable
fun Cover(app:PhoneApp,s:Shown,width:Dp,chosen:Boolean=false,modifier:Modifier=Modifier,onFocus:()->Unit={},onClick:()->Unit){
 val px=with(LocalDensity.current){width.roundToPx()}
 Box(Modifier.size(width,width*1.5f).then(modifier).onFocusChanged{if(it.isFocused)onFocus()}.phoneFocus(onClick,radius=ArtCorner,grow=COVER_GROW,active=chosen,look=PhoneLook.LIFT)
  .then(if(s.game.isPlaying)Modifier.playingRing(ArtCorner,app.settings.reducedMotion) else Modifier)
  .clip(ArtShape).background(MygsColors.Surface)){
  CoverFace(app.art,s.title,s.game,app.model.coverJob(s.game,s.job),s.offline,px,app.post,CoverSizes.PHONE,stillRing=false,setup=s.needsSetup)
 }
}

/** How far a list of covers runs past its slot on both sides, so its clip falls outside a chosen cover's halo. */
val HALO_BLEED=24.dp
fun Modifier.haloBleed()=layout{m,c->
 val e=HALO_BLEED.roundToPx();val p=m.measure(c.copy(minWidth=c.minWidth+2*e,maxWidth=c.maxWidth+2*e))
 layout(p.width-2*e,p.height){p.place(-e,0)}
}
/** The list dissolves at its top, under the bar, instead of cutting a halo or a cover in a straight line. */
fun Modifier.fadeTop(edge:Dp)=graphicsLayer{compositingStrategy=CompositingStrategy.Offscreen}.drawWithCache{
 val fade=Brush.verticalGradient(0f to Color.Transparent,1f to Color.Black,endY=edge.toPx())
 onDrawWithContent{drawContent();drawRect(fade,blendMode=BlendMode.DstIn)}
}

/** How much a focused or chosen cover grows: the TV's covers (tv LibraryScreen Tile). */
const val COVER_GROW=0.16f
/** Room around a cover [width] wide for half its growth (2:3, so 0.75 x width x grow) and the ring, whole dp rounded up: no edge or neighbour clips it. */
fun coverRoom(width:Dp):Dp=ceil(width.value*0.75f*COVER_GROW+RING_ROOM.value).dp

/** The copy the details' Play or Resume starts: the copy shown, not [Title.best]; null opens the game page. */
internal fun detailsPlay(s:Shown,online:Boolean):Game?=s.game.takeIf{it.running||it.ready&&online}

/**
 * The chosen game's name, facts and Play, for the Shelf. They follow [chosen] once it has rested
 * ([Motion.PEER], as the background): moving fast past covers lays out no details and loads no logos on the way.
 */
@Composable
fun GameDetails(app:PhoneApp,chosen:Shown,modifier:Modifier=Modifier,name:Dp=56.dp){
 var s by remember{mutableStateOf(chosen)}
 LaunchedEffect(chosen){if(s!=chosen){kotlinx.coroutines.delay(Motion.PEER.toLong());s=chosen}}
 val game=s.game
 val online=app.model.online(game.hostId)
 val host=app.model.host(game.hostId)?.name
 Column(modifier,verticalArrangement=Arrangement.spacedBy(6.dp)){
  GameTitle(app,s.title,game,Modifier.fillMaxWidth().height(name))
  BasicText(listOfNotNull(sourceName(game.source),host).joinToString("  ·  "),style=Phone.Caption,maxLines=1,overflow=TextOverflow.Ellipsis)
  factsLine(game.facts).takeIf{it.isNotEmpty()}?.let{BasicText(it,style=Phone.Caption,maxLines=2,overflow=TextOverflow.Ellipsis)}
  if(!online&&host!=null)BasicText("$host is offline",style=Phone.Caption.copy(color=MygsColors.Warn),maxLines=1)
  Spacer(Modifier.height(4.dp))
  val target=detailsPlay(s,online)
  val label=when{target==null->"Open";game.running&&game.now?.yours!=false->"Resume";else->playWord(game)}
  val primary=target!=null
  Box(Modifier.phoneFocus({if(target!=null)app.play(s.title,target) else app.open(s)},look=if(primary)PhoneLook.GLOW else PhoneLook.FLAT).clip(RoundedCornerShape(Phone.ControlRadius))
   .background(if(primary)MygsColors.Accent else MygsColors.Raised).height(Phone.RowHeight).width(128.dp),Alignment.Center){
   BasicText(label,style=Phone.Row.copy(color=if(primary)MygsColors.OnAccent else MygsColors.Foreground))
  }
 }
}

/**
 * The title's logo art (a copy that has one, else [game]), else its name, at [alignment] in [modifier]'s box; with [nameLate] the name also for a logo that is late.
 */
@Composable
fun GameTitle(app:PhoneApp,title:Title,game:Game,modifier:Modifier,alignment:Alignment=Alignment.CenterStart,nameLate:Boolean=false){
 TitleArt(app.art,title.copies.firstOrNull{it.hasLogo}?:game,app.post,modifier,alignment,nameLate=nameLate){
  BasicText(title.name,style=if(alignment==Alignment.BottomCenter)Phone.ItemTitle.copy(textAlign=TextAlign.Center) else Phone.ItemTitle,maxLines=2,overflow=TextOverflow.Ellipsis)
 }
}

/** Nothing passes the search or the filters: one line and the way out. */
@Composable
private fun NoTiles(app:PhoneApp,f:Filters,query:String){
 if(query.isNotBlank())return Empty("No games named \"${query.trim()}\"","Clear search"){app.query=""}
 if(f==Filters())Empty(f.emptyLine(),"Filter"){app.filterOpen=true}
 else Empty(f.emptyLine(),"Reset"){libraryFilters=Filters()}
}

/** One short line and the one useful action (docs/design.md section 7). */
@Composable
private fun Empty(line:String,action:String,onClick:()->Unit){
 Column(Modifier.fillMaxSize(),verticalArrangement=Arrangement.Center,horizontalAlignment=Alignment.CenterHorizontally){
  BasicText(line,style=Phone.ScreenTitle)
  Spacer(Modifier.height(12.dp))
  EmptyAction(action,onClick)
 }
}

@Composable
private fun EmptyAction(label:String,onClick:()->Unit){
 Box(Modifier.phoneFocus(onClick).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).height(Phone.RowHeight).padding(horizontal=16.dp),Alignment.Center){
  BasicText(label,style=Phone.Row)
 }
}
