package app.mygs.receiver.tv

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.MutatePriority
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.BringIntoViewSpec
import androidx.compose.foundation.gestures.LocalBringIntoViewSpec
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.gestures.stopScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.graphics.graphicsLayer
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import app.mygs.core.library.*
import app.mygs.core.stream.*
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig

/** The covers decoded past the row's last visible one: about a screen of the row. */
internal const val SHELF_AHEAD=9
/** The Shelf's saved focus after a game, until the game's buttons are composed and their first one takes it. */
internal const val SHELF_LANDING="landing"

/** The Shelf's covers from [first], as the app returns to it: [ArtCache.preload] decodes them before they are composed. */
fun shelfPage(model:LibraryModel,first:Int):List<Game> =libraryGames(model).drop(first).take(SHELF_AHEAD)
/** The Shelf's covers from [key]'s place, as the slot holds it after a game; [first] when it is not shown. */
fun shelfPage(model:LibraryModel,key:String?,first:Int):List<Game>{
 val shown=libraryShown(model)
 return shown.drop(shelfSelection(shown.map{it.title.key},key,first)).take(SHELF_AHEAD).map{it.game}
}

/** The selected cover's index: [wanted]'s, else the previous index within the list (the game left), else 0. */
fun shelfSelection(keys:List<String>,wanted:String?,previousIndex:Int):Int{
 if(keys.isEmpty())return 0
 val at=wanted?.let(keys::indexOf)?:-1
 return if(at>=0)at else previousIndex.coerceIn(0,keys.lastIndex)
}

/** The user stands on the top bar by a key of their own: a page that opens leaves focus there. At start the window put it there. */
internal fun leftOnBar(inTabs:Boolean,lastMoveAt:Long)=inTabs&&lastMoveAt>0
/** The Shelf opens on its cover, unless [onBar] (Search opens the Library with its field focused) or something else holds focus ([held]). */
internal fun coverTakesFocus(zone:ShelfZone,onBar:Boolean,held:Boolean)=zone==ShelfZone.COVER&&!onBar&&!held

internal fun shelfGameLeft(zone:ShelfZone,shown:String,keys:List<String>)=zone==ShelfZone.DETAILS&&shown !in keys

enum class MainRun{RUN,WAIT,SKIP}
/** A on a cover asked for [runFor]'s main action: run it only once the details hold that very game, never the one they showed before. */
fun mainFor(runFor:String?,bodyKey:String,shownKey:String?):MainRun=when{runFor==null->MainRun.SKIP;runFor!=bodyKey||shownKey!=runFor->MainRun.WAIT;else->MainRun.RUN}

/**
 * The TV Library as a Shelf: a row of covers, the focused one in a fixed slot at the row's start, and under it the
 * selected game's logo, tags and buttons, with its facts as a footer at the screen's bottom edge. A on a cover runs its
 * main action. Down morphs the screen into the game page's layout ([ShelfMorph]) with the main button focused, in one
 * move: the row leaves, the cover travels to the left of the logo, the info rises beside it with the facts under the
 * buttons and the details come in below; B, or Up from the buttons there, plays it back to the cover.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun ShelfScreen(app:TvApp,tiles:List<Shown>,px:Int,swap:androidx.compose.animation.core.Animatable<Float,*>){
 if(tiles.isEmpty())return
 val nav=app.nav;val page=nav.shelfPage;val row=nav.libraryShelf
 val launcher=BuildConfig.LAUNCHER
 val frost=LocalHomeFrost.current
 val scope=rememberCoroutineScope()
 val focusManager=LocalFocusManager.current
 val keys=remember(tiles){tiles.map{it.title.key}}
 // The focused cover's game at once; the logo, buttons and details follow it once focus rests ([bodyKey]).
 val sel=remember{mutableStateOf(keys[shelfSelection(keys,nav.shelfKey,0)])}
 val at=remember{intArrayOf(keys.indexOf(sel.value))}
 val bodySelection=remember{mutableStateOf(sel.value)}
 var bodyKey by bodySelection
 // Opened with the buttons' focus saved (after a game): the game view, its buttons take it, not the cover.
 val shelfZone=remember{mutableStateOf(if(nav.focus["shelf"]!=null)ShelfZone.DETAILS else ShelfZone.COVER)}
 var zone by shelfZone
 val morph=remember{ShelfMorph({zone==ShelfZone.DETAILS},{zone==ShelfZone.COVER})}
 val menu=if(frost!=null)remember(frost){
  ShelfGameMenu(frost,{app.ui.keys},{zone}){!morph.p.isRunning&&!page.isScrollInProgress&&!row.isScrollInProgress}
 } else null
 val defaultScroll=LocalBringIntoViewSpec.current
 val detailsScroll=remember(menu,defaultScroll){menu?.scroll?.guard(defaultScroll){app.ui.keys}?:defaultScroll}
 if(frost!=null)LaunchedEffect(frost){
  snapshotFlow{frost.anchor==GAME_FROST_ANCHOR}.collect{shown->
   if(shown){
    page.stopScroll(MutatePriority.PreventUserInput)
    row.stopScroll(MutatePriority.PreventUserInput)
   }
  }
 }
 morph.reduced=app.ui.reduced
 ShelfMotion(shelfZone,morph)
 // The row over the page while at rest on a cover ([rowOnTop] in its placement only).
 val rowOnTop=remember{derivedStateOf{zone==ShelfZone.COVER&&morph.p.value==0f}}
 // The selected cover hides while its double travels; read in the covers' draw alone, so it costs no step along the row.
 val hidden=remember{derivedStateOf{if(morph.p.value>0f)sel.value else null}}
 // A pressed on a cover: its game's main action runs once the body for it is composed.
 val run=remember{mutableStateOf<String?>(null)}
 var runFor by run
 val onButtons=remember{booleanArrayOf(false)}
 // Y on the Shelf opens that game's More once its body is composed.
 val more=remember{mutableStateOf<String?>(null)}
 var moreFor by more
 // MyGS Launcher: the Games tools, opened by Left on the first cover.
 // Kept in TvNav so Home's Games title slides with them.
 var tools by nav.shelfTools
 // The dots morph into the tools and back as they open and close.
 val toolsMorph=rememberToolsMorph{tools}
 // Only a new Left on the first cover opens them: a held one stops there ([ToolsGate]).
 val toolsGate=remember{ToolsGate()}
 val toolsFirst=remember{FocusRequester()}
 // Whether focus is in the Shelf: the remote's first press after touch brings it back to the selected cover.
 val holds=remember{booleanArrayOf(false)}
 val enter=remember{FocusRequester()}
 val requesters=remember{HashMap<String,FocusRequester>()}
 fun requester(key:String)=requesters.getOrPut(key){FocusRequester()}
 // Opened on a game further along (after a game, a refresh while away): it is in the slot from the first frame.
 remember{if(row.firstVisibleItemIndex!=at[0])row.requestScrollToItem(at[0])}
 // A new filter or sort selects the first game, in the slot; declared before the poll rule below,
 // which then finds that game selected.
 val filters=libraryFilters
 val filtered=remember{arrayOf(filters)}
 // The Launcher keeps the Shelf composed off its tab: it selects only while shown.
 val shelfActive by remember{derivedStateOf{!launcher||nav.top==Route.Home(Tab.LIBRARY)}}
 LaunchedEffect(keys,filters,shelfActive){
  if(!shelfActive)return@LaunchedEffect
  val reset=filtered[0]!=filters
  filtered[0]=filters
  val fold=shelfGameLeft(zone,bodyKey,keys)
  if(fold){
   zone=ShelfZone.COVER;nav.focus.remove("shelf");page.requestScrollToItem(0)
   runFor=null;moreFor=null
  }
  val i=if(reset)0 else shelfSelection(keys,nav.shelfKey?:sel.value,at[0])
  if(reset||fold||i!=at[0])row.requestScrollToItem(i)
  val key=keys[i]
  val focusCover=fold&&!tools&&!nav.overlayOpen&&nav.layer==null&&
   (!BuildConfig.LAUNCHER||nav.homeRow==HomeRow.GAMES)
  // The replacement cover selects itself as focus reaches it, after the details have folded.
  if(focusCover)for(attempt in 0 until 10){
   if(nav.overlayOpen||nav.layer!=null||BuildConfig.LAUNCHER&&nav.homeRow!=HomeRow.GAMES)break
   if(runCatching{requester(key).requestFocus()}.getOrDefault(false)&&sel.value==key)return@LaunchedEffect
   withFrameNanos{}
  }
  if(launcher||key!=sel.value||reset)nav.backdrop=tiles[i].game
  at[0]=i;sel.value=key;nav.shelfKey=key
 }
 // A new search selects its first match, in the slot; clearing it keeps the game chosen, as a poll does above.
 val query=libraryQuery
 val searched=remember{arrayOf(query)}
 LaunchedEffect(query){
  if(searched[0]==query)return@LaunchedEffect
  searched[0]=query
  if(query.isEmpty()&&sel.value in keys)return@LaunchedEffect
  at[0]=0;sel.value=keys[0];nav.shelfKey=keys[0];nav.backdrop=tiles[0].game;row.requestScrollToItem(0)
 }
 // A game landed here while the Shelf stayed open (a home entry): that game in the slot, its buttons focused.
 val landedAt=remember{nav.landed}
 LaunchedEffect(nav.landed){
  if(nav.landed==landedAt)return@LaunchedEffect
  val i=shelfSelection(keys,nav.shelfKey,at[0]);at[0]=i;sel.value=keys[i];bodyKey=keys[i];nav.shelfKey=keys[i]
  if(launcher)nav.backdrop=tiles[i].game
  zone=if(nav.focus["shelf"]==SHELF_LANDING)ShelfZone.DETAILS else ShelfZone.COVER
  page.requestScrollToItem(0);row.requestScrollToItem(i);nav.windowFocus++
 }
 // A game the system search chose while the Shelf stayed open: that cover in the slot and focused, not its buttons.
 val pickedAt=remember{nav.shelfPick}
 LaunchedEffect(nav.shelfPick){
  val pick=nav.shelfPick
  if(pick==null||pick===pickedAt)return@LaunchedEffect
  val k=pick.key;val i=keys.indexOf(k)
  if(i<0)return@LaunchedEffect
  tools=false;zone=ShelfZone.COVER
  at[0]=i;sel.value=k;nav.shelfKey=k;nav.backdrop=tiles[i].game;page.requestScrollToItem(0);row.requestScrollToItem(i)
  withFrameNanos{};runCatching{requester(k).requestFocus()}
 }
 // The details composed ahead go before the game changes: the new game's are never composed on the way past. They go a
 // frame ahead of the new game's head, so no one frame both forgets the old details and composes the new head (release
 // trace on the TV: 38 ms of recompose, 12.8 ms of it forgetting). Not cancelled midway: a move between the two frames
 // would leave the old game's details dropped and never staged again.
 LaunchedEffect(Unit){snapshotFlow{sel.value}.collectLatest{k->if(k!=bodyKey){delay(SETTLE_MS)
  kotlinx.coroutines.withContext(kotlinx.coroutines.NonCancellable){morph.ready=false;morph.staged=0;withFrameNanos{};bodyKey=k}
 }}}
 val latest=remember{arrayOfNulls<GameBodyState>(1)}
 // A variant change can update the selected tile's art without moving its focus.
 if(launcher&&shelfActive)LaunchedEffect(tiles){
  tiles.firstOrNull{it.title.key==sel.value}?.let{nav.backdrop=it.game}
 }
 // Back to the cover: the details scroll back to their top first, so the reverse morph starts from the game page layout.
 fun toCover(){scope.launch{if(page.firstVisibleItemIndex>0||page.firstVisibleItemScrollOffset>0)page.animateScrollToItem(0);runCatching{requester(sel.value).requestFocus()}}}
 // Into the game view with the game's own first button (Wake, its main action, else More) focused, by its requester once
 // the body for this cover is composed: the buttons are drawn away from where they are laid out while the morph runs,
 // so a spatial search would find another cover. One request, no focus restore: nothing else moves focus on the way.
 fun toDetails(){
  menu?.scroll?.allowFocusScroll()
  zone=ShelfZone.DETAILS;bodyKey=sel.value
  // Into its buttons is looking at it: MyGS Launcher clears its New mark.
  tiles.firstOrNull{it.title.key==sel.value}?.let{app.model.seen(it.title,BuildConfig.LAUNCHER)}
  scope.launch{repeat(30){
   withFrameNanos{}
   if(nav.overlayOpen||BuildConfig.LAUNCHER&&nav.homeRow!=HomeRow.GAMES)return@launch
   if(latest[0]?.title?.key==sel.value&&enter.requestFocus(FocusDirection.Enter))return@launch
  }}
 }
 val inputMode=LocalInputModeManager.current.inputMode
 // MyGS Launcher: the Shelf is Home's Games row; it takes focus and Back only while that row is Home's focused one.
 fun onHomeRow()=!BuildConfig.LAUNCHER||nav.homeRow==HomeRow.GAMES
 // MyGS Launcher: off the Games row the info and details lie below the screen, so they record no drawing: Home shown
 // again (from a tab) drew all of them on its first frame. They draw again as the row is chosen, and stop once the
 // page has slid away from it. Read in their draw alone, so the switch recomposes nothing.
 // Read without observing: a read here would recompose the whole Shelf at the next row change.
 val drawBody=remember{mutableStateOf(androidx.compose.runtime.snapshots.Snapshot.withoutReadObservation{onHomeRow()})}
 if(BuildConfig.LAUNCHER)LaunchedEffect(Unit){snapshotFlow{nav.homeRow==HomeRow.GAMES}.collectLatest{on->
  if(!on)delay(Motion.DRILL.toLong());drawBody.value=on
 }}
 LaunchedEffect(inputMode){
  if(inputMode==InputMode.Keyboard&&coverTakesFocus(zone,leftOnBar(nav.inTabs,app.ui.lastMoveAt),tools||nav.overlayOpen||holds[0]||!onHomeRow())){delay(30);runCatching{requester(sel.value).requestFocus()}}
 }
 // The tools take focus once composed; the search opened from their tool gives it back to them when it closes.
 // Read in the effect, not in this composition: opening the tools recomposes none of the Shelf.
 LaunchedEffect(Unit){snapshotFlow{tools&&!nav.searchOpen}.collectLatest{want->
  if(want)repeat(10){if(runCatching{toolsFirst.requestFocus()}.getOrDefault(false))return@collectLatest;delay(30)}
 }}
 // The hook is built once: it reads the covers as they are now, not as first composed.
 val keysNow by rememberUpdatedState(keys);val tilesNow by rememberUpdatedState(tiles)
 val back=remember{{
  if(shelfKey(zone,ShelfInput.B,true,true) is ShelfMove.Focus){toCover();true}
  // MyGS Launcher, on a cover: B goes to the first game, then back to the Apps row.
  else if(BuildConfig.LAUNCHER)when(homeBack(HomeRow.GAMES,at[0])){
   HomeBack.FIRST->{app.ui.cue(Cue.BACK);at[0]=0;val k=keysNow[0];sel.value=k;nav.shelfKey=k;nav.backdrop=tilesNow[0].game;row.requestScrollToItem(0);scope.launch{withFrameNanos{};runCatching{requester(k).requestFocus()}};true}
   // Home moves focus up to the Apps row ([HomeRows]).
   else->{app.ui.cue(Cue.BACK);nav.homeRow=HomeRow.APPS;true}
  }
  else false
 }}
 // Out of the tools: the selected cover takes focus as the row slides back, and the Shelf keeps its Back.
 fun closeTools(){runCatching{requester(sel.value).requestFocus()};tools=false;if(nav.onBack==null)nav.onBack=back}
 // A tool's menu closed: B steps back one layer, so the tools stay open with focus on the tool it opened from.
 fun toolMenuClosed(){scope.launch{repeat(10){withFrameNanos{};if(toolsMorph.focusTool())return@launch}}}
 // MyGS Launcher: Down on Apps lands on the selected cover, wherever the row was left.
 val focusCover=remember{{tools=false;runCatching{requester(sel.value).requestFocus()}.getOrDefault(false)}}
 DisposableEffect(Unit){
  // Composed again under an open panel (a filter emptied and refilled the list): the panel keeps Back.
  if(!nav.panelOpen&&onHomeRow())nav.onBack=back
  if(BuildConfig.LAUNCHER)nav.focusShelf=focusCover
  onDispose{
   tools=false
   if(nav.onBack===back)nav.onBack=null
   if(nav.focusShelf===focusCover)nav.focusShelf=null
   // Back from another tab or a game: the selected cover, the page at rest.
   if(zone!=ShelfZone.COVER){nav.focus.remove("shelf");page.requestScrollToItem(0)}
  }
 }
 // MyGS Launcher: Home left the Games row (the Home key, a search result elsewhere): the game view folds back into its cover.
 // Watched, not read here: a row change must not recompose the whole Shelf as the page starts to slide.
 if(BuildConfig.LAUNCHER)LaunchedEffect(Unit){snapshotFlow{nav.homeRow==HomeRow.GAMES}.collect{on->
  if(on)return@collect
  tools=false
  if(zone!=ShelfZone.COVER){zone=ShelfZone.COVER;nav.focus.remove("shelf");page.requestScrollToItem(0)}
 }}
 // MyGS Launcher keeps Home composed under the other pages ([KeptHome]): leaving it folds the game view back into its
 // cover, as this screen's disposal did, so Back from a tab finds the selected cover and the page at rest.
 val pageHidden=LocalPageHidden.current
 if(BuildConfig.LAUNCHER)LaunchedEffect(Unit){snapshotFlow{pageHidden()}.collect{h->
  if(h&&zone!=ShelfZone.COVER){tools=false;zone=ShelfZone.COVER;nav.focus.remove("shelf");page.requestScrollToItem(0)}
 }}
 val keyed=Modifier.onPreviewKeyEvent{e->
  val native=e.nativeKeyEvent
  when(shelfFaceKey(zone,native.keyCode,native.action,native.repeatCount,BuildConfig.LAUNCHER,!tools&&!nav.overlayOpen)){
   ShelfMove.Menu->{app.ui.cue(Cue.CONFIRM);bodyKey=sel.value;moreFor=sel.value;return@onPreviewKeyEvent true}
   ShelfMove.Consume->return@onPreviewKeyEvent true
   else->Unit
  }
  // The tools column moves its own focus.
  if(tools)return@onPreviewKeyEvent false
  val input=when(e.key){Key.DirectionUp->ShelfInput.UP;Key.DirectionDown->ShelfInput.DOWN;else->return@onPreviewKeyEvent false}
  if(e.type!=KeyEventType.KeyDown)return@onPreviewKeyEvent false
  // Up from the details' top is Up from the buttons there.
  when(val move=shelfKey(zone,input,true,onButtons[0])){
   // The press's one cue now: the focus moves made for it in code are silent.
   is ShelfMove.Focus->{app.ui.cueMove();if(move.zone==ShelfZone.COVER)toCover() else toDetails();true}
   ShelfMove.Tabs->{
    // MyGS Launcher: Up returns to Apps, the row above Games.
    if(BuildConfig.LAUNCHER){app.ui.cueMove();nav.homeRow=HomeRow.APPS}
    else runCatching{nav.tabFocus.getValue(Tab.LIBRARY).requestFocus()};true}
   // Down the details: the next item below, else one eased scroll when nothing below takes focus.
   else->zone==ShelfZone.DETAILS&&input==ShelfInput.DOWN&&(focusManager.moveFocus(FocusDirection.Down)||
    run{scope.launch{page.animateScrollBy(page.layoutInfo.viewportSize.height*0.6f,Motion.page(app.ui.fastMove))};true})
  }
 }
 // The Shelf's keys and Back hook cover the row and the page, not the layers over them (a side panel has its own).
 // A side panel's close clears the Back hook (PanelSheet): focus coming back to the page sets it again.

 val buttonsChanged=remember(menu,page,scope){ {has:Boolean->
  onButtons[0]=has
  // Wait for the focused button's own bring-into-view before scrolling the whole head back.
  if(has){
   if(zone==ShelfZone.DETAILS&&menu?.scroll?.holds(app.ui.keys)!=true)scope.launch{
    repeat(2){withFrameNanos{}}
    if(menu?.scroll?.holds(app.ui.keys)!=true)page.animateScrollToItem(0)
   }
   zone=ShelfZone.DETAILS
  }
 } }
 val active=remember{mutableStateOf<ShelfHeadSlot?>(null)}
 val warm=remember{mutableStateOf<ShelfHeadSlot?>(null)}
 val details=rememberUpdatedState(::toDetails)
 ShelfBodies(app,shelfActive,sel,bodySelection,shelfZone,morph,run,more,latest,details,active,warm)
 Box(Modifier.fillMaxSize()){
  BoxWithConstraints(Modifier.fillMaxSize().onPlaced{morph.container=it}
   // MyGS Launcher: focus coming down from Apps takes Back from Home's rows.
   .onFocusChanged{holds[0]=it.hasFocus;if(it.hasFocus&&!tools&&(nav.onBack==null||BuildConfig.LAUNCHER&&!nav.panelOpen))nav.onBack=back}.then(keyed)){
   val area=maxHeight
   val columns=pageCardColumns(maxWidth-SHELF_INFO_START)
   // Room after the last cover so it can reach the slot.
   val end=(maxWidth-SHELF_START-SHELF_COVER).coerceAtLeast(SHELF_START)+ROW_BLEED
   val density=LocalDensity.current
   val rtl=LocalLayoutDirection.current==LayoutDirection.Rtl
   morph.rtl=rtl
   // The row: always composed, so Back focuses its cover at once; in the details it is moved and faded, never laid out again.
   // Clipped at its top alone, so sliding up it never draws over the tab bar while the lifted cover's shadow shows below it.
   // MyGS Launcher: only while it slides; at rest the focused cover's halo rises over the bar whole.
   // MyGS Launcher: the covers run on to the screen's edges past the side margins.
   // At rest it is over the page, so a tap or the mouse reaches the covers; moving, the travelling cover passes above it.
   Box(Modifier.layout{m,c->val p=m.measure(c);layout(p.width,p.height){p.place(0,0,if(rowOnTop.value)1f else 0f)}}
    .fillMaxWidth().toScreenEdges(ROW_BLEED).topClip{if(!BuildConfig.LAUNCHER||morph.p.value>0f)0f else Float.NEGATIVE_INFINITY}.then(morph.row)){
    val slot=remember(density,rtl,menu){
     val normal=with(density){SlotSpec((SHELF_START+ROW_BLEED).toPx(),rtl)}
     menu?.scroll?.guard(normal){app.ui.keys}?:normal
    }
    CompositionLocalProvider(LocalBringIntoViewSpec provides slot){
     // Up from a cover goes to the Library tab ([ShelfMove.Tabs]).
     // MyGS Launcher: the row's own bounds hold the lifted cover's halo and shadow ([SHELF_ROW_ROOM]): its clip never cuts them.
     LazyRow(Modifier.fillMaxWidth().swapIn(swap,density).liftRoom(SHELF_ROW_ROOM,SHELF_ROW_ROOM).rowToolsShift({tools})
      .onFocusChanged{if(it.hasFocus){zone=ShelfZone.COVER;nav.focus.remove("shelf")}}
      // Entering the row from above lands on the selected cover, not the nearest one.
      .focusProperties{onEnter={runCatching{requester(sel.value).requestFocus()}}}
      .focusGroup(),
      state=row,contentPadding=PaddingValues(start=SHELF_START+ROW_BLEED,end=end,top=SHELF_TOP+SHELF_ROW_ROOM,bottom=SHELF_TOP+SHELF_ROW_ROOM),
      horizontalArrangement=Arrangement.spacedBy(SHELF_GAP)){
      itemsIndexed(tiles,key={_,s->s.title.key}){i,s->
       val key=s.title.key
       // Read here alone: a focus move recomposes the two covers whose selection changed, not the row.
       // Only while the row has the Shelf's focus: below it the buttons alone restore focus (a closed panel, a regained window).
       val selected by remember(key){derivedStateOf{sel.value==key&&zone==ShelfZone.COVER}}
       val entry=if(selected)Modifier.remembered("library","cover",first=true,active=::onHomeRow) else Modifier
       val travel=remember(key){Modifier.drawWithContent{if(hidden.value!=key)drawContent()}}
       // Its focus look waits for its double to land (ungrown), then grows and rings in, so nothing pops.
       val away by remember(key){derivedStateOf{hidden.value==key}}
       fun select(){sel.value=key;at[0]=i;nav.shelfKey=key;nav.backdrop=s.game}
       val keepCover={frost?.anchor==GAME_FROST_ANCHOR&&sel.value==key}
       val softened=frost?.run{Modifier.aroundMenu(keepCover,outset=28.dp)}?:Modifier
       val tracked=if(selected)menu?.run{Modifier.track(ShelfGameMenu.Artwork.ROW_COVER)}?:Modifier else Modifier
       // MyGS Launcher: three dots before the first cover say the row's tools lie past it.
       val dots=if(BuildConfig.LAUNCHER&&i==0)Modifier.toolDots(toolsMorph,SHELF_LIFT+TOOL_DOTS_GAP,LocalRowShade.current) else Modifier
       Tile(app,s,px,dots.then(travel).width(SHELF_COVER).then(softened).then(tracked).focusRequester(requester(key)).then(entry)
        .then(rowEnds(i,tiles.size,if(BuildConfig.LAUNCHER){{e->if(toolsGate.opens(app.ui,e)){app.ui.cue(Cue.NAVIGATE);tools=true}}}else null)),
        onFocused={select();if(i==0)toolsGate.arrived(app.ui.directionHeld,app.ui.directionUps)},look=!away,newMark=BuildConfig.LAUNCHER,kind=FocusLook.COVER,holdLook=if(frost!=null)keepCover else null){
        // A tap or click on another cover selects it, to the slot; on the selected one it is A.
        tools=false
        if(BuildConfig.LAUNCHER)nav.homeRow=HomeRow.GAMES
        menu?.scroll?.allowFocusScroll()
        if(sel.value!=key){select();runCatching{requester(key).requestFocus()};scope.launch{row.animateScrollToItem(i)}}
        else{bodyKey=key;runFor=key}
       }
      }
     }
    }
    // Composed while closed too, so Left only flips state ([RowTools]).
    if(BuildConfig.LAUNCHER)RowTools(app,remember{gamesTools(app,::toolMenuClosed)},toolsMorph,Modifier.align(Alignment.CenterStart).padding(start=ROW_BLEED+SHELF_INFO_START),
     onExitRight=::closeTools,firstFocus=toolsFirst)
   }
   // Over the row, so the travelling cover passes above its neighbours.
   CompositionLocalProvider(LocalBringIntoViewSpec provides detailsScroll,LocalShelfGameMenu provides menu){
    ShelfPage(app,page,swap,density,{tools},::onHomeRow,drawBody,active,warm,shelfZone,morph,area,columns,enter,buttonsChanged)
   }
  }
  ShelfLayers(app,active,menu)
 }
}

@Composable
private fun ShelfPage(app:TvApp,page:androidx.compose.foundation.lazy.LazyListState,swap:androidx.compose.animation.core.Animatable<Float,*>,
 density:androidx.compose.ui.unit.Density,tools:()->Boolean,onHomeRow:()->Boolean,drawBody:State<Boolean>,active:State<ShelfHeadSlot?>,
 warm:State<ShelfHeadSlot?>,zone:State<ShelfZone>,morph:ShelfMorph,area:Dp,columns:Int,enter:FocusRequester,onButtons:(Boolean)->Unit){
 val launcher=BuildConfig.LAUNCHER
 LazyColumn(Modifier.fillMaxSize().swapIn(swap,density).rowToolsShift(tools)
  .focusProperties{onEnter={if(!onHomeRow())cancelFocusChange()}}.focusGroup().drawWithContent{if(drawBody.value)drawContent()},
  state=page,contentPadding=PaddingValues(bottom=SHELF_BOTTOM),verticalArrangement=Arrangement.spacedBy(SHELF_INFO_GAP)){
  if(launcher)item(key="head"){ShelfWarmHead(app,active,warm,morph,area,enter,onButtons)}
  val b=active.value?.body?.value
  if(b!=null)gameBodyItems(app,b,cover=false,armed=if(launcher)false else shelfArmed(zone.value),focusPrefix="shelf",
   columns=columns,shelf=morph,area=area,enter=enter,includeHead=!launcher,onButtons=onButtons)
 }
}

@Composable
private fun ShelfMotion(zone:State<ShelfZone>,morph:ShelfMorph){
 val open=zone.value==ShelfZone.DETAILS
 LaunchedEffect(open){morph.go(open)}
}

@Composable
private fun ShelfLayers(app:TvApp,active:State<ShelfHeadSlot?>,menu:ShelfGameMenu?){
 val body=active.value?.body?.value?:return
 CompositionLocalProvider(LocalShelfGameMenu provides menu){GameBodyLayers(app,body,"shelf")}
}

@Composable
private fun ShelfBodies(app:TvApp,shelfActive:Boolean,sel:State<String>,selection:State<String>,zone:State<ShelfZone>,
 morph:ShelfMorph,run:MutableState<String?>,more:MutableState<String?>,latest:Array<GameBodyState?>,toDetails:State<()->Unit>,
 active:MutableState<ShelfHeadSlot?>,warm:MutableState<ShelfHeadSlot?>){
 val nav=app.nav;val launcher=BuildConfig.LAUNCHER
 val header=LocalGamesHeader.current
 val bodyKey=selection.value
 val showBody=header.value&&shelfActive
 val prepared=rememberShelfWarmKey(launcher&&shelfActive,header,sel,selection,zone)
 val activeKey=bodyKey.takeIf{showBody}
 // Keep the prepared game's model and the head's content identity when it becomes active.
 val warmKey=prepared?.takeUnless{it==activeKey}
 var shown:ShelfHeadSlot?=null
 var incoming:ShelfHeadSlot?=null
 for(gameKey in listOfNotNull(activeKey,warmKey))key(gameKey){
  val current=gameKey==activeKey
  val model=rememberGameBody(app,gameKey,updateBackdrop=!launcher,active=current,opened={opensGame(zone.value)})
  val state=rememberUpdatedState(model)
  val slot=remember{ShelfHeadSlot(state)}
  if(current)shown=slot else incoming=slot
 }
 active.value=shown;warm.value=incoming
 val body=shown?.body?.value
 val runFor=run.value;val moreFor=more.value
 latest[0]=body
 // The details of the game whose info shows are composed and measured ahead once focus has rested on it: Down then
 // opens them without a frame that composes them all (round 2 on the TV: 330 to 1,400 ms). A new game drops them
 // first, so passing over covers composes none.
 // They come in one item a frame (the details, then each section), so no one frame at rest composes them all either.
 LaunchedEffect(bodyKey,showBody){morph.ready=false;morph.staged=0;if(showBody){delay(DETAILS_AHEAD_MS);morph.ready=true}}
 // Keyed on the count too: the page often loads after the first items were staged, and its sections still come in ahead.
 val ahead=1+(body?.banners?.size?:0)
 LaunchedEffect(bodyKey,ahead){morph.stageAhead(ahead){withFrameNanos{}}}
 val bodyShown=body?.title?.key
 // After a game: the played game's own first button (Wake, its main action, else More), not one it may not draw.
 // Derived: nav.focus changes on every focus move anywhere (the Apps row above too), which must not recompose the Shelf.
 val landed by remember{derivedStateOf{nav.focus["shelf"]==SHELF_LANDING}}
 val landing=body?.takeIf{landed&&it.title.key==nav.shelfKey}?.entry
 LaunchedEffect(landing){if(landing!=null){nav.focus["shelf"]=landing;nav.windowFocus++}}

 LaunchedEffect(moreFor,bodyShown){
  val b=latest[0]?.takeIf{moreFor!=null&&it.title.key==moreFor}?:return@LaunchedEffect
  more.value=null;b.panel.tab=null;b.moreOpen=true
 }
 LaunchedEffect(bodyKey,runFor,bodyShown){
  if(mainFor(runFor,bodyKey,bodyShown)!=MainRun.RUN)return@LaunchedEffect
  run.value=null
  val b=latest[0]?:return@LaunchedEffect
  when(coverA(b.main,b.wake)){
   CoverA.RUN->b.runMain()
   // A never starts an install: the game view opens on its Install button.
   CoverA.OPEN->toDetails.value()
   CoverA.NONE->{app.ui.cue(Cue.ERROR);toDetails.value()}
  }
 }

}

/**
 * A game ended whose cover a filter hides ([keys] the covers shown): its ended note and the host's launch question
 * over the Shelf, keyed on the player's phase since no selected game carries them.
 */
@Composable
fun HiddenEnded(app:TvApp,keys:Collection<String>){
 val e=(app.player.phase as? Phase.Ended)?.takeIf{it.title.key !in keys}?:return
 val context=androidx.compose.ui.platform.LocalContext.current
 // Once per game: a note alone is told and the phase cleared; with a question it stays until answered or cancelled.
 LaunchedEffect(e.game){
  // The question's title says the note already, and a toast would lie over its answers.
  if(e.question!=null)return@LaunchedEffect
  e.endedNote(e.title.key)?.let{android.widget.Toast.makeText(context,tr(it),android.widget.Toast.LENGTH_LONG).show()}
  app.player.acknowledge()
 }
 EndedQuestion(app,e){app.player.acknowledge();app.nav.windowFocus++}
}

/**
 * Right on the last cover and Left on the first stay put: the row does not loop, and focus does not leave it sideways.
 * With [onStart] (MyGS Launcher), Left on the first cover opens the row's tools instead.
 */
private fun rowEnds(index:Int,count:Int,onStart:((android.view.KeyEvent)->Unit)?)=Modifier.onPreviewKeyEvent{
 if(it.key!=Key.DirectionRight&&it.key!=Key.DirectionLeft)return@onPreviewKeyEvent false
 if(towardsEnd(it.key==Key.DirectionRight,Strings.rightToLeft))index==count-1
 else index==0&&run{if(onStart!=null&&it.type==KeyEventType.KeyDown)onStart(it.nativeKeyEvent);true}
}

/**
 * Clips what is drawn above [top] (the box's top edge unless given; none at minus infinity) only: below and beside it a lifted item's shadow
 * shows. Read in the draw phase.
 */
internal fun Modifier.topClip(top:()->Float={0f})=drawWithContent{
 val far=size.width+size.height;val t=top()
 if(t.isInfinite())drawContent() else clipRect(-far,t,size.width+far,size.height+far){this@drawWithContent.drawContent()}
}

/**
 * Focus brings a cover to the slot at the row's start ([start] from its edge; the right edge in a right-to-left language).
 * MyGS Launcher: the box asked for is the cover's resting box however far it has lifted ([tvFocus] reports it so), so a
 * cover lands the same whether focus reaches it grown or still ungrown (round 5 on the TV: back from the game view a
 * cover landed one lift past the content start).
 */
@OptIn(ExperimentalFoundationApi::class)
internal class SlotSpec(private val start:Float,private val rtl:Boolean):BringIntoViewSpec{
 override fun calculateScrollDistance(offset:Float,size:Float,containerSize:Float)=
  if(rtl)offset+size-(containerSize-start) else offset-start
}

/** Faded by [swap] (0 hidden, 1 shown) and lowered a little while it fades in, read in the draw layer alone. */
internal fun Modifier.swapIn(swap:androidx.compose.animation.core.Animatable<Float,*>,density:androidx.compose.ui.unit.Density)=graphicsLayer{
 val t=swap.value;alpha=t;translationY=(1f-t)*with(density){SWAP_RISE.toPx()}
}
private val SWAP_RISE=16.dp
