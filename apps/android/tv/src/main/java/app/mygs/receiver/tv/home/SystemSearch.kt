package app.mygs.receiver.tv

import app.mygs.ui.cornerPx
import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.unit.dp
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.layout
import kotlinx.coroutines.launch
import app.mygs.ui.rememberHomeGradient
import app.mygs.ui.ROW_TINT
import app.mygs.ui.R
import app.mygs.ui.ArtCorner

/** A settings row search can land on: its category and row keys, the category's and the row's names. */
data class SettingHit(val cat:String,val catLabel:String,val key:String,val title:String)

/** What a system search found: apps, games (by title key) and settings rows. */
data class SearchResults(val apps:List<HomeApp>,val games:List<String>,val settings:List<SettingHit>)

/** A word of a name starting with [q]: compiled once per query, not once per name. */
internal fun wordStart(q:String)=Regex("[^\\p{L}\\p{N}]"+Regex.escape(q))

/** 0 when [name] starts with [q], 1 when one of its words does ([word], from [wordStart]), 2 when it only contains it, null when it does not. */
internal fun matchRank(name:String,q:String,word:Regex=wordStart(q)):Int?{
 val n=name.lowercase()
 return when{n.startsWith(q)->0;word.containsMatchIn(n)->1;q in n->2;else->null}
}

private fun <T> ranked(items:List<T>,q:String,name:(T)->String):List<T>{
 val word=wordStart(q)
 return items.mapIndexedNotNull{i,it->matchRank(name(it),q,word)?.let{r->Triple(r,i,it)}}.sortedWith(compareBy({it.first},{it.second})).map{it.third}
}

/** Only what [scope] looks through: apps, games, or everything. */
fun SearchResults.within(scope:SearchScope)=when(scope){
 SearchScope.ALL->this
 SearchScope.APPS->SearchResults(apps,emptyList(),emptyList())
 SearchScope.GAMES->SearchResults(emptyList(),games,emptyList())
}

/** Where Up and Down go in the search: the field, then each section's first item, top to bottom. */
enum class SearchStop{FIELD,APPS,GAMES,SETTINGS}

/** The nearest stop [step] (-1 up, 1 down) from [from] that has results; null past the top or the bottom. */
internal fun nextStop(from:SearchStop,step:Int,found:SearchResults):SearchStop?{
 val has=listOf(true,found.apps.isNotEmpty(),found.games.isNotEmpty(),found.settings.isNotEmpty())
 var i=from.ordinal+step
 while(i in has.indices){if(has[i])return SearchStop.entries[i];i+=step}
 return null
}

/** The field's placeholder: it names what the search looks through. */
fun searchHint(scope:SearchScope,home:Boolean=HOME_APP)=when(scope){SearchScope.ALL->if(home)"Apps, games and settings" else "Games and settings";SearchScope.APPS->"Search apps";SearchScope.GAMES->"Search games"}

/** Search across apps, games ([games]: title key to name) and settings rows, best matches first; nothing for an empty query. */
fun searchAll(query:String,apps:List<HomeApp>,games:List<Pair<String,String>>,settings:List<SettingHit>):SearchResults{
 val q=query.trim().lowercase()
 if(q.isEmpty())return SearchResults(emptyList(),emptyList(),emptyList())
 return SearchResults(ranked(apps,q){it.label},ranked(games,q){it.second}.map{it.first},ranked(settings,q){it.title})
}

internal fun searchOpener(from:androidx.compose.ui.geometry.Rect?,reduced:Boolean)=if(reduced)null else from

/**
 * The system search (X, Search in the bar, or a row's Search tool): one field, then what matches as apps, games and
 * settings rows, as GNOME's and KDE's searches do, laid out for the TV. A row's tool narrows it
 * to that row's kind ([TvNav.searchScope]). A opens the result; B closes.
 */
@androidx.compose.runtime.Composable
fun SystemSearch(app:TvApp){
 val nav=app.nav
 val context=androidx.compose.ui.platform.LocalContext.current
 val lists=app.homeLists
 val launcher=app.ui.settings.launcher
 val apps=arrangeApps(lists?.apps.orEmpty(),launcher.appOrder,launcher.hiddenApps)
 val activity=context as android.app.Activity
 val shown=app.libraryShelf?.tiles.orEmpty()
 val within=androidx.compose.runtime.remember{nav.searchScope}
 var query by androidx.compose.runtime.remember{androidx.compose.runtime.mutableStateOf(androidx.compose.ui.text.input.TextFieldValue(""))}
 // Built with the first letter, not as the search opens: its first frames are the opening move's.
 val wanted=within==SearchScope.ALL&&query.text.isNotBlank()
 val settings=androidx.compose.runtime.remember(wanted,app.support,app.updates){if(wanted)settingHits(app,activity) else emptyList()}
 val found=androidx.compose.runtime.remember(query.text,apps,shown,settings){searchAll(query.text,apps,shown.map{it.title.key to it.title.name},settings).within(within)}
 val field=androidx.compose.runtime.remember{androidx.compose.ui.focus.FocusRequester()}
 val firstApp=androidx.compose.runtime.remember{androidx.compose.ui.focus.FocusRequester()}
 val firstGame=androidx.compose.runtime.remember{androidx.compose.ui.focus.FocusRequester()}
 val firstSetting=androidx.compose.runtime.remember{androidx.compose.ui.focus.FocusRequester()}
 val appsRow=androidx.compose.foundation.lazy.rememberLazyListState()
 val gamesRow=androidx.compose.foundation.lazy.rememberLazyListState()
 var fieldFocused by androidx.compose.runtime.remember{androidx.compose.runtime.mutableStateOf(false)}
 // It grows out of where it was opened (the bar's search, or a row's Search tool) and goes back into it.
 val open=androidx.compose.runtime.remember{androidx.compose.animation.core.Animatable(0f)}
 val scope=androidx.compose.runtime.rememberCoroutineScope()
 val spec=androidx.compose.animation.core.tween<Float>(if(app.ui.reduced)Motion.MICRO else Motion.DRILL,easing=Motion.Easing)
 androidx.compose.runtime.LaunchedEffect(Unit){open.animateTo(1f,spec);if(within==SearchScope.ALL)app.readPages(activity)}
 fun close(){nav.searchOpen=false}
 fun back(){scope.launch{open.animateTo(0f,spec);nav.searchOpen=false}}
 // B closes the search before anything under it answers (nav.overlayOpen keeps the screen under it from taking focus or
 // changing tabs). Closed, the screens put focus back where it was and the next search looks through everything again.
 androidx.compose.runtime.DisposableEffect(Unit){
  nav.search.back={back();true};nav.search.covers={coversScreen(open.value)}
  onDispose{nav.search.back={false};nav.search.covers={false};nav.searchScope=SearchScope.ALL;nav.windowFocus++}
 }
 androidx.compose.runtime.LaunchedEffect(Unit){androidx.compose.runtime.withFrameNanos{};runCatching{field.requestFocus()}}
 /** Focus [to], the first item of a row, with the row back at its start; false when there is no such row. */
 fun land(to:androidx.compose.ui.focus.FocusRequester,row:androidx.compose.foundation.lazy.LazyListState?,has:Boolean):Boolean{
  if(!has)return false
  scope.launch{row?.scrollToItem(0);androidx.compose.runtime.withFrameNanos{};runCatching{to.requestFocus()}}
  return true
 }
 fun Modifier.vertical(up:()->Boolean,down:()->Boolean)=onPreviewKeyEvent{e->
  if(e.type!=KeyEventType.KeyDown)false
  else when(e.key){Key.DirectionUp->up();Key.DirectionDown->down();else->false}
 }
 // Up and Down land on the first item of the next section that has results, its row back at its start.
 fun go(from:SearchStop,step:Int)=when(nextStop(from,step,found)){
  SearchStop.FIELD->land(field,null,true);SearchStop.APPS->land(firstApp,appsRow,true)
  SearchStop.GAMES->land(firstGame,gamesRow,true);SearchStop.SETTINGS->land(firstSetting,null,true);null->false
 }
 fun Modifier.stops(at:SearchStop)=vertical({go(at,-1)}){go(at,1)}
 val px=with(androidx.compose.ui.platform.LocalDensity.current){72.dp.roundToPx()}
 val from=searchOpener(androidx.compose.runtime.remember{nav.searchFrom},app.ui.reduced)
 val gradient=rememberHomeGradient()
 androidx.compose.foundation.Canvas(androidx.compose.ui.Modifier.fillMaxSize()){
  // Flat and, once open, opaque: Home's fixed gradient at Settings' calm strength, no frost.
  val t=open.value
  drawRect(Tv.Background,alpha=t)
  gradient?.let{drawImage(it,dstSize=androidx.compose.ui.unit.IntSize(size.width.toInt(),size.height.toInt()),alpha=t*SEARCH_GROUND)}
 }
 val start=Tv.ContentStart
 androidx.compose.foundation.layout.Box(androidx.compose.ui.Modifier.fillMaxSize()
  .graphicsLayer{
   val t=open.value;alpha=t
   // Before anything is typed the field is all there is, and it fades as one in its own small layer: no screen-sized buffer.
   if(query.text.isEmpty())compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha
   // One scale for both sides, moving from the opener's centre to the screen's: it grows, it does not morph.
   if(from!=null&&size.width>0f){
    val s0=(from.width/size.width).coerceIn(0.1f,1f)
    scaleX=s0+(1f-s0)*t;scaleY=scaleX
    translationX=(from.center.x-size.width/2)*(1f-t);translationY=(from.center.y-size.height/2)*(1f-t)
   }
  }
  .focusProperties{onExit={cancelFocusChange()}}.focusGroup()){
  // Full width, so result rows run on to the screen's edges; the field, titles and rows start at the content start.
  androidx.compose.foundation.layout.Column(androidx.compose.ui.Modifier.fillMaxSize().verticalScroll(androidx.compose.foundation.rememberScrollState()).padding(vertical=36.dp),
   verticalArrangement=androidx.compose.foundation.layout.Arrangement.spacedBy(12.dp)){
   androidx.compose.foundation.layout.Row(androidx.compose.ui.Modifier.padding(horizontal=start).fillMaxWidth()
    .graphicsLayer{if(open.value<1f)compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.Offscreen}
    .clip(androidx.compose.foundation.shape.RoundedCornerShape(Tv.ControlRadius))
    .background(if(fieldFocused)Tv.Accent.copy(alpha=ROW_TINT) else Tv.Raised).padding(horizontal=18.dp,vertical=12.dp),
    verticalAlignment=androidx.compose.ui.Alignment.CenterVertically,horizontalArrangement=androidx.compose.foundation.layout.Arrangement.spacedBy(12.dp)){
    androidx.compose.foundation.Image(androidx.compose.ui.res.painterResource(R.drawable.ic_search),null,androidx.compose.ui.Modifier.size(20.dp),colorFilter=androidx.compose.ui.graphics.ColorFilter.tint(if(fieldFocused)Tv.Foreground else Tv.Muted))
    androidx.compose.foundation.layout.Box(androidx.compose.ui.Modifier.weight(1f)){
     if(query.text.isEmpty())Txt(searchHint(within),Tv.ItemTitle.copy(fontFamily=null,color=Tv.Muted,fontWeight=androidx.compose.ui.text.font.FontWeight.Normal))
     // Down leaves the field for the first result, with or without the keyboard showing.
     androidx.compose.foundation.text.BasicTextField(query,{if(it.text!=query.text)app.saver.wake();query=it},androidx.compose.ui.Modifier.fillMaxWidth().focusRequester(field)
      .onFocusChanged{fieldFocused=it.isFocused}
      .stops(SearchStop.FIELD),
      singleLine=true,textStyle=Tv.ItemTitle.copy(fontFamily=null),cursorBrush=androidx.compose.ui.graphics.SolidColor(Tv.Accent),
      keyboardOptions=androidx.compose.foundation.text.KeyboardOptions(imeAction=androidx.compose.ui.text.input.ImeAction.Search))
    }
   }
   // Room above a row for its focused item's lift; 12 dp under the title, as on Home. Below, each item keeps its name's line,
   // which also holds the shadow: no extra band under the row.
   val rowPad=androidx.compose.foundation.layout.PaddingValues(start=start,end=start,top=12.dp)
   if(lists!=null&&found.apps.isNotEmpty()){
    ResultSection("Apps",Glyph.APPS){
    androidx.compose.foundation.lazy.LazyRow(androidx.compose.ui.Modifier.fillMaxWidth()
     .stops(SearchStop.APPS),
     state=appsRow,horizontalArrangement=androidx.compose.foundation.layout.Arrangement.spacedBy(16.dp),contentPadding=rowPad){
     items(found.apps.size,key={found.apps[it].pkg}){i->val a=found.apps[i]
      Lifted{AppBanner(lists.banners,a,false,if(i==0)androidx.compose.ui.Modifier.focusRequester(firstApp) else androidx.compose.ui.Modifier,{},{}){close();lists.installed.launch(a.pkg)}}}
    }}
   }
   if(found.games.isNotEmpty()){
    val byKey=shown.associateBy{it.title.key}
    ResultSection("Games",Glyph.PAD){
    androidx.compose.foundation.lazy.LazyRow(androidx.compose.ui.Modifier.fillMaxWidth()
     .stops(SearchStop.GAMES),
     // Below the row, room for the focused cover's name so it never meets the Settings title.
     state=gamesRow,horizontalArrangement=androidx.compose.foundation.layout.Arrangement.spacedBy(14.dp),
     contentPadding=androidx.compose.foundation.layout.PaddingValues(start=start,end=start,top=12.dp,bottom=16.dp)){
     items(found.games.size,key={found.games[it]}){i->val s=byKey.getValue(found.games[i])
      Lifted{Named(s.title.name,app.ui.reduced,gamesRow,i){p->Washed(!s.game.installed,app.ui.reduced,p){
       Tile(app,s,px,androidx.compose.ui.Modifier.width(COVER_W).then(if(i==0)androidx.compose.ui.Modifier.focusRequester(firstGame) else androidx.compose.ui.Modifier),onFocused={},kind=FocusLook.TILE){close();nav.pickGame(s.title.key)}}}}}
    }}
   }
   if(found.settings.isNotEmpty()){
    RowTitle("Settings",Glyph.SETTINGS,androidx.compose.ui.Modifier.padding(start=Tv.ContentStart))
    found.settings.take(12).forEachIndexed{i,h->
     PanelRow("${h.title} · ${h.catLabel}",androidx.compose.ui.Modifier.padding(horizontal=start).widthIn(max=560.dp).then(if(i==0)androidx.compose.ui.Modifier.focusRequester(firstSetting).vertical({go(SearchStop.SETTINGS,-1)}){false} else androidx.compose.ui.Modifier),
      onClick={close();nav.home(Tab.SETTINGS);nav.settingsTarget=h.cat to h.key})
    }
   }
   if(query.text.isNotBlank()&&found.apps.isEmpty()&&found.games.isEmpty()&&found.settings.isEmpty())Txt("Nothing found",Tv.Row.copy(color=Tv.Muted),androidx.compose.ui.Modifier.padding(horizontal=start))
  }
 }
}

/** A result row under its title, styled and placed as Home's row titles: its glyph and name at the content start. */
@androidx.compose.runtime.Composable
private fun ResultSection(title:String,glyph:Glyph,row:@androidx.compose.runtime.Composable ()->Unit)=androidx.compose.foundation.layout.Column{
 RowTitle(title,glyph,androidx.compose.ui.Modifier.padding(start=Tv.ContentStart));row()
}

/** Draws [content] above its row neighbours while it holds focus, so its lift and shadow are never under the next item. */
@androidx.compose.runtime.Composable
private fun Lifted(content:@androidx.compose.runtime.Composable ()->Unit){
 val z=androidx.compose.runtime.remember{androidx.compose.runtime.mutableFloatStateOf(0f)}
 androidx.compose.foundation.layout.Box(androidx.compose.ui.Modifier.onFocusChanged{z.floatValue=if(it.hasFocus)1f else 0f}
  .layout{m,c->val p=m.measure(c);layout(p.width,p.height){p.place(0,0,zIndex=z.floatValue)}}){content()}
}

/** Home's gradient over the search's dark ground: Settings' calm strength (CALM_ALPHA in TvApp.kt), so result rows read. */
private const val SEARCH_GROUND=0.6f

/** A game result's cover width; its height is the cover's 2:3. */
private val COVER_W=72.dp
/** A game result's name line at most: wider than the cover so a title reads, centred under it. */
private val COVER_NAME_W=160.dp

/** Where a cover's name starts in its row: centred on [coverCentre], kept between [min] and [max] so neither edge cuts it. */
internal fun nameLeft(coverCentre:Int,width:Int,min:Int,max:Int):Int=(coverCentre-width/2).coerceIn(min,(max-width).coerceAtLeast(min))

/**
 * A cover with its [name] under it while focused, as an app result shows its label: the line is always kept, so nothing
 * moves, and it follows the cover's grown edge. The slot stays the cover's width; the name overflows it, centred, and is
 * kept inside the [row] (item [index]) by its content start.
 */
@androidx.compose.runtime.Composable
private fun Named(name:String,reduced:Boolean,row:androidx.compose.foundation.lazy.LazyListState,index:Int,content:@androidx.compose.runtime.Composable (focus:androidx.compose.animation.core.Animatable<Float,*>)->Unit){
 val p=rememberFocusProgress()
 val scope=androidx.compose.runtime.rememberCoroutineScope()
 androidx.compose.foundation.layout.Column(androidx.compose.ui.Modifier
  .onFocusChanged{f->scope.launch{p.settle(if(f.hasFocus)1f else 0f,if(reduced||f.hasFocus)Motion.micro() else Motion.peer())}},
  horizontalAlignment=androidx.compose.ui.Alignment.CenterHorizontally,verticalArrangement=androidx.compose.foundation.layout.Arrangement.spacedBy(14.dp)){
  content(p)
  Txt(name,Tv.Row.copy(textAlign=androidx.compose.ui.text.style.TextAlign.Center),androidx.compose.ui.Modifier
   // Zero wide, so the slot is the cover's; placed (read in placement, so a scroll re-places it) centred and clamped.
   .layout{m,c->val t=m.measure(c.copy(minWidth=0,maxWidth=COVER_NAME_W.roundToPx()))
    layout(0,t.height){
     val info=row.layoutInfo;val item=info.visibleItemsInfo.firstOrNull{it.index==index}
     val centre=(item?.let{it.offset-info.viewportStartOffset}?:0)+COVER_W.roundToPx()/2
     val margin=Tv.ContentStart.roundToPx()
     t.place(if(item==null)-t.width/2 else nameLeft(centre,t.width,margin,info.viewportSize.width-margin)-centre,0)
    }}
   .followLift(p,FocusLook.TILE,COVER_W*3/2).graphicsLayer{alpha=p.value})
 }
}

/** How much light a focused, greyed (not installed) cover gets: its lift and shadow alone are lost on the dark search. */
private const val COVER_WASH=0.22f

/**
 * Over a focused cover when [on] (not installed, so greyed), a flat light wash, screened, scaled with the cover's
 * [FocusLook.TILE] lift, on the name's [p].
 */
@androidx.compose.runtime.Composable
private fun Washed(on:Boolean,reduced:Boolean,p:androidx.compose.animation.core.Animatable<Float,*>,content:@androidx.compose.runtime.Composable ()->Unit){
 if(!on)return content()
 androidx.compose.foundation.layout.Box(androidx.compose.ui.Modifier
  .drawWithContent{
   drawContent()
   val v=p.value
   if(v>0f)scale(if(reduced)1f else 1f+(FocusLook.TILE.scale-1f)*v){
    drawRoundRect(androidx.compose.ui.graphics.Color.White,alpha=COVER_WASH*v,cornerRadius=androidx.compose.ui.geometry.CornerRadius(ArtCorner.cornerPx(this,size)),blendMode=androidx.compose.ui.graphics.BlendMode.Screen)
   }
  }){content()}
}
