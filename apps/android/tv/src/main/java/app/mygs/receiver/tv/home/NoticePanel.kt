package app.mygs.receiver.tv

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.findRootCoordinates
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.graphics.drawable.toBitmap
import app.mygs.ui.AskCard
import app.mygs.ui.ageText
import app.mygs.ui.askButtons
import app.mygs.ui.askFrom
import app.mygs.ui.askTitle
import app.mygs.ui.joinButtons
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import app.mygs.ui.FROST_DIM
import app.mygs.ui.LAYER_DIM
import app.mygs.ui.LocalFrost
import app.mygs.ui.Cue
import app.mygs.ui.R
import app.mygs.ui.ROW_TINT

/**
 * Both flavors' notifications: flat cards at the right edge, out of the bell's corner, in the
 * long-press menu's style ([AnchoredMenu]: its surface, radius and accent wash on focus), over the screen blurred a bit and
 * dimmed ([Frost]); the heading, Clear all and the keys are flat pills. Select runs the focused card's action, Right (or
 * Menu) reaches its Dismiss, Back closes one layer at a time. Clear all sits at the top and on Y; needs-you items stay.
 */
private val SHEET_INSET=12.dp
private val PAD=16.dp
/** The gap between the heading and the first card. */
private val AIR=20.dp
/** The list's inset on the screen side. The heading and the keys float over the list, so its clip sits at the screen's top and bottom. */
private val SIDE=PAD
private val END=SHEET_INSET+AIR
private val SHEET_W=SIDE+368.dp+END
private val ICON=32.dp
private val CLOSE=28.dp
private val ICON_GAP=14.dp
/** An open group's items sit this far in from its card. */
private val INDENT=16.dp
/** The heading's band, one flat pill ([PILL_H]) high, over the list. */
private val HEAD=SHEET_INSET+PAD+40.dp
/** Where a focused card is kept: clear of the heading and the safe edge. */
private val ROOM_TOP=HEAD+AIR
private val ROOM_BOTTOM=SHEET_INSET+PAD+AIR
/** A collapsed group's second card peeks this far below its first. */
private val STACK=8.dp

/** Where focus is in the sheet, for Back's layers. */
private class NoticeLayers{
 /** Set while a card's Dismiss has focus: puts focus back on its card. */
 var toCard:(()->Unit)?=null
 /** The open group the focused row belongs to (or heads). */
 var group:String?=null
 /** The question or join request whose card has focus. */
 var ask:String?=null
}

/** Whether a card newly focused at [top] to [bottom] (in a list [viewH] high) must scroll to keep [above] and [below] clear: not when it already sits inside. */
internal fun needsScroll(top:Float,bottom:Float,viewH:Float,above:Float,below:Float)=top<above||bottom>viewH-below

/** How long an open waits for the screen's copy (not its blur) before the slide starts: the copy is of the screen without the cards. */
internal const val COPY_WAIT_MS=150L

/** How long after Home starts the notifications are composed, hidden, so even the first open only flips state. */
private const val NOTICES_AHEAD_MS=4000L
/** No direction key for this long before they are composed ahead, looked at this often. */
private const val KEYS_QUIET_MS=1000L
private const val KEYS_LOOK_MS=100L

/** Returns once no direction key is [held] and the last press is [KEYS_QUIET_MS] old ([sinceMove]). */
internal suspend fun awaitKeysQuiet(held:()->Boolean,sinceMove:()->Long,wait:suspend (Long)->Unit={delay(it)}){
 while(held()||sinceMove()<KEYS_QUIET_MS)wait(KEYS_LOOK_MS)
}

/**
 * The notifications, composed on their first open or a few seconds after Home starts once the direction keys rest, whichever comes first, and kept:
 * an open or a close then only flips state (round 11 on the TV: the first composition, its list and its text measure
 * were 60 to 100 ms of the open's first frame, the removal and its focus search 40 to 100 ms of the close's).
 * Reads [TvNav.noticesOpen] here alone, so nothing above recomposes for it.
 */
@Composable
fun NoticeLayer(app:TvApp){
 val nav=app.nav
 val ever=remember{mutableStateOf(false)}
 LaunchedEffect(Unit){androidx.compose.runtime.snapshotFlow{nav.noticesOpen}.first{it};ever.value=true}
 LaunchedEffect(Unit){
  delay(NOTICES_AHEAD_MS)
  awaitKeysQuiet({app.ui.directionHeld},{android.os.SystemClock.uptimeMillis()-app.ui.lastMoveAt})
  ever.value=true
 }
 if(ever.value||nav.noticesOpen)NoticePanel(app)
}

@Composable
private fun NoticePanel(app:TvApp){
 val nav=app.nav;val ui=app.ui;val context=LocalContext.current
 val notices=LocalNotices.current
 // Read again on return from Android's notification access screen, so Allow goes once access is granted. Only the
 // Launcher has the listener to allow.
 fun access()=!HOME_APP||AndroidNotices.granted(context)
 var granted by remember{mutableStateOf(access())}
 androidx.lifecycle.compose.LifecycleResumeEffect(Unit){granted=access();onPauseOrDispose{}}
 val open=remember{Animatable(0f)}
 val scope=rememberCoroutineScope()
 val spec=tween<Float>(if(ui.reduced)Motion.MICRO else Motion.PEER,easing=Motion.Easing)
 // Closing is quick: the bar comes back with it ([TvNav.noticesShade]).
 val closeSpec=tween<Float>(Motion.MICRO,easing=Motion.Easing)
 // Whether focus is still in the sheet: a removed card takes its focus with it.
 val inSheet=remember{BooleanArray(1)}
 // closing: set while closed or closing; B before the opening slide starts must not be undone by it.
 val closing=remember{booleanArrayOf(true)}
 // One frosted copy of the screen behind the cards, taken as they open and faded in once blurred; till then the plain dim.
 val frost=LocalFrost.current
 var frosted by remember{mutableStateOf<ImageBitmap?>(null)}
 val frostIn=remember{Animatable(0f)}
 val list=androidx.compose.foundation.lazy.rememberLazyListState()
 fun close(){if(closing[0])return;closing[0]=true;scope.launch{try{open.animateTo(0f,closeSpec)}finally{
  // Focus goes back before the cards are let go, so no focus search runs over Home for it. Not when Home closed them
  // meanwhile: focus is going to Home's first app. Moved, focus has left the sheet now, while its focus callbacks wait for
  // the next applyChanges: the close must not clear the bell's focus as if a card still held it.
  val to=nav.overlayFrom?:nav.bell
  if(nav.noticesOpen){if(runCatching{to.requestFocus()}.getOrDefault(false))inSheet[0]=false;nav.noticesOpen=false}
 }}}

 // An app's notification leaves when Android cancels it, a moment later: hidden here at once.
 var hidden by remember{mutableStateOf(emptySet<String>())}
 var opened by remember{mutableStateOf(emptySet<String>())}
 val shown=remember(notices,hidden){if(hidden.isEmpty())notices else notices.filter{it.key !in hidden}}
 val asks=app.asks;val join=asks.join;val questions=asks.open
 val rows=remember(shown,opened,join,questions){noticeRows(shown,opened,join,questions)}
 // How long ago each card came: the time of the open, refreshed at an open a minute on (and as the list changes).
 var now by remember{androidx.compose.runtime.mutableLongStateOf(System.currentTimeMillis())}
 androidx.compose.runtime.LaunchedEffect(notices){now=System.currentTimeMillis()}
 val canClear=remember(shown){clearAllOf(shown).isNotEmpty()}
 val layers=remember{NoticeLayers()}
 val requesters=remember{HashMap<String,FocusRequester>()}
 fun req(key:String)=requesters.getOrPut(key){FocusRequester()}
 // The Allow card or the empty line: where focus lands when no card is left.
 val rest=if(!granted)ALLOW else EMPTY
 val home=rows.firstOrNull()?.key?:rest
 fun focusLater(key:String,onlyIfLost:Boolean){scope.launch{withFrameNanos{};withFrameNanos{}
  if(!onlyIfLost||!inSheet[0])runCatching{req(key).requestFocus()}.onFailure{runCatching{req(rest).requestFocus()}}}}

 // An answered card takes its focus with it: the next one gets it. Kept as the rows change, before the focus is lost.
 val was=remember{arrayOf(rows)};val heir=remember{arrayOfNulls<String>(1)}
 if(was[0]!==rows){heir[0]=focusHeir(was[0],rows,layers.ask);was[0]=rows}
 val rowsNow=androidx.compose.runtime.rememberUpdatedState(rows)
 val restNow=androidx.compose.runtime.rememberUpdatedState(rest)
 var dismissFocus by remember{mutableStateOf<String?>(null)}
 LaunchedEffect(dismissFocus){
  val target=dismissFocus?:return@LaunchedEffect
  withFrameNanos{};withFrameNanos{}
  if(!closing[0]){
   val current=rowsNow.value
   val key=if(current.any{it.key==target})target else current.firstOrNull()?.key?:restNow.value
   val index=current.indexOfFirst{it.key==key}.takeIf{it>=0}?:if(key==ALLOW)current.size.coerceAtLeast(1) else 0
   if(list.layoutInfo.visibleItemsInfo.none{it.key==key})list.scrollToItem(index)
   runCatching{req(key).requestFocus()}
  }
  dismissFocus=null
 }

 fun dismiss(row:NoticeRow){
  val gone=dismissedBy(row);if(gone.isEmpty())return
  val keys=gone.mapTo(HashSet()){it.key}
  val after=noticeRows(shown.filter{it.key !in keys},opened,join,questions)
  dismissFocus=focusAfterDismiss(rows,after,row)?:rest
  layers.toCard=null
  if(after.none{it.key==layers.group})layers.group=null
  hidden=hidden+keys
  gone.forEach{dismissNotice(app,it)}
 }
 fun clearAll(){
  val gone=clearAllOf(shown);if(gone.isEmpty())return
  ui.cue(Cue.CONFIRM)
  dismissFocus=rows.firstOrNull{it is NoticeRow.Ask||it is NoticeRow.Join||it is NoticeRow.One&&!clearable(it.n)}?.key?:rest
  hidden=hidden+gone.map{it.key}
  gone.forEach{dismissNotice(app,it)}
 }
 fun toggle(g:NoticeRow.Group){
  if(g.open){opened=opened-g.key;layers.group=null} else {opened=opened+g.key;layers.group=g.key}
 }
 fun back(){
  when(noticeBack(layers.toCard!=null,layers.group!=null)){
   NoticeStep.TO_CARD->layers.toCard?.invoke()
   NoticeStep.COLLAPSE->{val g=layers.group!!;opened=opened-g;layers.group=null;focusLater(g,onlyIfLost=false)}
   else->close()
  }
 }
 // Open and close flip state on the kept cards: the copy, the slide and focus follow [TvNav.noticesOpen].
 val backNow=androidx.compose.runtime.rememberUpdatedState({back()})
 val focusManager=androidx.compose.ui.platform.LocalFocusManager.current
 LaunchedEffect(Unit){
  androidx.compose.runtime.snapshotFlow{nav.noticesOpen}.collectLatest{on->
   if(on){
    closing[0]=false
    val t=System.currentTimeMillis();if(t-now>=60_000L)now=t
    launch{withFrameNanos{};withFrameNanos{};runCatching{req(rowsNow.value.firstOrNull()?.key?:restNow.value).requestFocus()}}
    if(frost!=null){
     val copied=kotlinx.coroutines.CompletableDeferred<Unit>()
     launch{try{frosted=frost.snapshot(Tv.Background.copy(alpha=FROST_DIM).toArgb()){copied.complete(Unit)};if(frosted!=null)frostIn.animateTo(1f,Motion.micro())}finally{copied.complete(Unit)}}
     kotlinx.coroutines.withTimeoutOrNull(COPY_WAIT_MS){copied.await()}
    }
    // Seen once the bar is gone (or the open is cut off), so its count does not change and redraw the bar on the way in.
    try{if(!closing[0])open.animateTo(1f,spec)}finally{ui.settings.launcher.seeNotices(System.currentTimeMillis())}
   } else {
    // Closed by B (focus is back already) or from outside (Home): hidden, its copy let go, back at its start for the next open.
    closing[0]=true;dismissFocus=null
    // Closed from outside with focus still on a card: let go, as removing the cards did; Home's items take it.
    if(inSheet[0])focusManager.clearFocus(force=true)
    open.snapTo(0f);frosted=null;frostIn.snapTo(0f)
    if(opened.isNotEmpty())opened=emptySet()
    // Each open starts with every notice Android still has, as a fresh sheet did: a dismiss that did not take shows again.
    if(hidden.isNotEmpty())hidden=emptySet()
    layers.group=null;layers.toCard=null;layers.ask=null
    if(list.firstVisibleItemIndex!=0||list.firstVisibleItemScrollOffset!=0)list.scrollToItem(0)
   }
  }
 }
 // Gone with Home (a game starting): the bar's shade and what the open cards answer go with it.
 DisposableEffect(Unit){
  nav.noticesShade={open.value}
  nav.notices.back={backNow.value();true};nav.notices.covers={coversScreen(open.value,if(frosted==null)0f else frostIn.value)}
  onDispose{nav.noticesShade={0f};nav.notices.back={false};nav.notices.covers={false}}
 }

 // Closed, the cards lie far off screen (placed, not unplaced, so their layers stay: [KeptHome]): nothing drawn or touched.
 val placed=remember{androidx.compose.runtime.derivedStateOf{nav.noticesOpen||open.value>0f}}
 Box(Modifier.fillMaxSize().layout{m,c->val p=m.measure(c);layout(p.width,p.height){val away=keptHomeAway(placed.value);p.place(p.width*away,p.height*away)}}
  // Hidden, no focus search enters the cards.
  .focusProperties{onEnter={if(closing[0])cancelFocusChange()}}){
 // The screen behind, blurred and dimmed; a tap or click beside the cards closes them, as B does. The frost has its dim
 // baked in: once in, it is one opaque pass, not the copy and a full-screen dim over it (release trace on the TV).
 Canvas(Modifier.fillMaxSize().pointerInput(Unit){detectTapGestures{ui.cue(Cue.BACK);close()}}){
  val t=open.value;val f=frosted;val k=if(f==null)0f else frostIn.value
  if(f!=null&&k>0f)drawImage(f,dstSize=androidx.compose.ui.unit.IntSize(size.width.toInt(),size.height.toInt()),alpha=t*k,filterQuality=androidx.compose.ui.graphics.FilterQuality.Low)
  if(k<1f)drawRect(Tv.Background.copy(alpha=LAYER_DIM*t*(1f-k)))
 }
 Box(Modifier.fillMaxSize(),contentAlignment=Alignment.CenterEnd){
  Box(Modifier.width(SHEET_W).fillMaxHeight()
   .graphicsLayer{
    // Alpha on each draw, not an offscreen copy of the cards every frame of the slide.
    compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha
    val t=open.value;alpha=t
    // Slides a little in from the right edge; with reduced motion it only fades.
    if(!ui.reduced)translationX=(1f-t)*size.width*0.25f
   }
   .pointerInput(Unit){detectTapGestures{}}
   .onKeyEvent{e->
    val step=noticeStep(e.nativeKeyEvent.keyCode,false,false)
    if(step!=NoticeStep.CLEAR_ALL&&step!=NoticeStep.CLOSE)false
    else{
     if(step==NoticeStep.CLOSE&&e.type==KeyEventType.KeyUp&&!e.nativeKeyEvent.isCanceled){ui.cue(Cue.BACK);close()}
     if(step==NoticeStep.CLEAR_ALL&&e.type==KeyEventType.KeyDown&&e.nativeKeyEvent.repeatCount==0)clearAll()
     true
    }
   }
   // Focus never leaves the open sheet: a card that goes takes its focus with it, and it comes back to the first card.
   .onFocusChanged{inSheet[0]=it.hasFocus;if(!it.hasFocus&&!closing[0]&&dismissFocus==null)focusLater(heir[0]?:home,onlyIfLost=true)}.focusProperties{onExit={if(!closing[0])cancelFocusChange()}}.focusGroup()){
   LazyColumn(Modifier.fillMaxSize(),list,contentPadding=PaddingValues(start=SIDE,end=END,top=ROOM_TOP,bottom=ROOM_BOTTOM),verticalArrangement=Arrangement.spacedBy(12.dp)){
     if(rows.isEmpty())item(EMPTY){
      // One calm line, focusable so focus stays in the sheet.
      Box(Modifier.fillMaxWidth().background(Tv.Surface,CARD).padding(vertical=48.dp).focusRequester(req(EMPTY)).onFocusChanged{if(it.isFocused){layers.toCard=null;layers.group=null}}.focusable(),
       contentAlignment=Alignment.Center){Txt("No notifications",Tv.Row.copy(color=Tv.Muted))}
     }
     items(rows,key={it.key},contentType={when(it){is NoticeRow.One->0;is NoticeRow.Group->1;is NoticeRow.Ask,is NoticeRow.Join->2}}){row->
      when(row){
       is NoticeRow.Ask->{val a=row.ask
        // Its default answer has focus first; a question answered on its host has none, so the card takes it.
        val at=if(a.ask.inPlace)a.ask.question!!.first.coerceAtLeast(0) else 0
        val buttons=askButtons(a,fill=false,{close();asks.openWindow(a)}){asks.answer(a,it)}
        AskCard(askFrom(a),ageText(a.ask.created,now),askTitle(a),buttons,
         Modifier.askFocus(layers,row.key).then(if(buttons.isEmpty())Modifier.focusRequester(req(row.key)).tvFocus(null,grow=0f,kind=FocusLook.ROW) else Modifier),
         asks.error(a),asks.sending(a),{if(it==at)Modifier.focusRequester(req(row.key)) else Modifier},picture={NoticeIconView(NoticeIcon.Mygs)},look=TV_ASK)
       }
       is NoticeRow.Join->AskCard(row.ask.from,null,row.ask.title,joinButtons{close();openJoin(app)},Modifier.askFocus(layers,row.key),
        button={Modifier.focusRequester(req(row.key))},picture={NoticeIconView(NoticeIcon.Mygs)},look=TV_ASK)
       is NoticeRow.One->{val n=row.n
        // Under an open group the group's line names the source: its items show only how long ago.
        val inGroup=row.group!=null
        NoticeCard(req(row.key),layers,row.group,if(inGroup)null else n.pkg?.let{NoticeIcon.App(it)}?:NoticeIcon.Mygs,if(inGroup)"" else n.from,
         noticeAge(n.time,now),n.title,n.body,n.needsYou,
         stack=false,indent=row.group!=null,
         onAction=n.action?.let{{close();openNotice(app,context,n)}},
         onDismiss=if(clearable(n))({dismiss(row)}) else null)
       }
       is NoticeRow.Group->{val n=row.items[0];val o=row.open
        // One call for both states, so the focused card stays the same card as it opens and closes.
        NoticeCard(req(row.key),layers,if(o)row.key else null,n.pkg?.let{NoticeIcon.App(it)}?:NoticeIcon.Mygs,row.from,
         if(o)"${row.items.size} notifications" else noticeAge(n.time,now),if(o)null else n.title,if(o)"" else n.body,false,
         stack=!o,indent=false,onAction={toggle(row)},onDismiss={dismiss(row)},more=if(o)null else "+${row.items.size-1} more")
       }
      }
     }
     if(!granted)item(ALLOW){
      NoticeCard(req(ALLOW),layers,null,NoticeIcon.Bell,"Android",null,"App notifications","Show other apps' notifications here",false,
       stack=false,indent=false,onAction={
        // Many TV builds have no notification access screen: Android's Settings instead.
        fun start(action:String)=runCatching{context.startActivity(android.content.Intent(action).addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK))}
        start("android.settings.ACTION_NOTIFICATION_LISTENER_SETTINGS").onFailure{start(android.provider.Settings.ACTION_SETTINGS)}
       },onDismiss=null)
     }
   }
   // Title, and Clear all a step up from the first card: each its own flat pill, over the list.
   Row(Modifier.fillMaxWidth().padding(start=SIDE,end=END,top=SHEET_INSET+PAD).height(PILL_H),verticalAlignment=Alignment.CenterVertically){
    Box(Modifier.height(PILL_H).background(Tv.Surface,CARD).padding(horizontal=PAD),contentAlignment=Alignment.Center){Txt("Notifications",Tv.ItemTitle)}
    Spacer(Modifier.weight(1f))
    // Down goes straight to the first card: the pill floats over the list, so a focus search finds nothing below it.
    val firstKey=rows.firstOrNull()?.key?:if(!granted)ALLOW else EMPTY
    if(canClear)Box(Modifier.height(PILL_H).focusProperties{down=req(firstKey)}.onFocusChanged{if(it.isFocused){layers.toCard=null;layers.group=null}}
     .tvFocus({clearAll()},radius=Tv.CardRadius,grow=0f,kind=FocusLook.ROW).background(Tv.Surface,CARD).padding(horizontal=PAD),contentAlignment=Alignment.Center){
     Txt("Clear all",Tv.Button)
    }
   }
  }
 }
 }
}

private val CARD=RoundedCornerShape(Tv.CardRadius)
private const val ALLOW="allow"
private const val EMPTY="empty"

/** A focused card is scrolled clear of the heading and the safe edge, unless it already sits inside. */
@Composable
private fun Modifier.keptClear():Modifier{
 val scope=rememberCoroutineScope();val had=remember{BooleanArray(1)}
 val view=remember{androidx.compose.foundation.relocation.BringIntoViewRequester()};val box=remember{IntArray(2)};val at=remember{arrayOfNulls<androidx.compose.ui.layout.LayoutCoordinates>(1)}
 val above=with(LocalDensity.current){ROOM_TOP.toPx()};val below=with(LocalDensity.current){ROOM_BOTTOM.toPx()}
 return bringIntoViewRequester(view).onSizeChanged{box[0]=it.width;box[1]=it.height}
  // The list fills the screen's height: where the card sits in it, so a card already clear is not scrolled (a wasted scroll on
  // every open). Kept from placement and read at focus: onGloballyPositioned would run on every card each frame of the slide.
  .onPlaced{at[0]=it}
  .onFocusChanged{
   if(it.hasFocus&&!had[0]&&at[0].let{c->c==null||!c.isAttached||run{val y=c.positionInRoot().y;needsScroll(y,y+box[1],c.findRootCoordinates().size.height.toFloat(),above,below)}})scope.launch{view.bringIntoView(androidx.compose.ui.geometry.Rect(0f,-above,box[0].toFloat(),box[1]+below))}
   had[0]=it.hasFocus
  }
}
/** A question's card [key] in the list: no Dismiss and no group while it has focus. */
@Composable
private fun Modifier.askFocus(layers:NoticeLayers,key:String)=keptClear().onFocusChanged{if(it.hasFocus){layers.toCard=null;layers.group=null;layers.ask=key}}

/**
 * One card: icon, the source and how long ago, the title and up to two lines of text, and a round Dismiss at its end
 * that shows while the card has focus. [group] names the open group it heads or sits in.
 * Focus is drawn, not composed: a move recomposes no card.
 */
@Composable
private fun NoticeCard(focus:FocusRequester,layers:NoticeLayers,group:String?,icon:NoticeIcon?,from:String,age:String?,title:String?,body:String,needsYou:Boolean,
 stack:Boolean,indent:Boolean,onAction:(()->Unit)?,onDismiss:(()->Unit)?,more:String?=null){
 val ui=LocalTvUi.current
 val lift=remember{Animatable(0f)};val shown=remember{Animatable(0f)}
 val scope=rememberCoroutineScope()
 val dismissFocus=remember{FocusRequester()}
 val onX=remember{BooleanArray(1)}
 var xFocused by remember{mutableStateOf(false)}
 val canDismiss=onDismiss!=null
 // The card or its Dismiss has focus. A move between the two passes through "neither" for an instant: a frame's grace,
 // or the lift would drop and Dismiss would stop taking focus as it gets it.
 var rowFocused by remember{mutableStateOf(false)}
 val hasNow=remember{BooleanArray(1)}
 LaunchedEffect(canDismiss){androidx.compose.runtime.snapshotFlow{rowFocused}.collectLatest{on->
  launch{shown.settle(if(on&&canDismiss)1f else 0f,Motion.micro())}
  lift.settle(if(on)1f else 0f,if(ui.reduced)Motion.micro() else if(on)Motion.focus() else Motion.peer())
 }}
 Box(Modifier.fillMaxWidth().padding(start=if(indent)INDENT else 0.dp).keptClear()
  .noticeSurface(if(stack)STACK else 0.dp,needsYou){lift.value}
  .padding(bottom=if(stack)STACK else 0.dp)
  .onFocusChanged{
   hasNow[0]=it.hasFocus
   if(it.hasFocus){rowFocused=true;layers.ask=null} else scope.launch{withFrameNanos{};if(!hasNow[0])rowFocused=false}
  }){
  Row(Modifier.fillMaxWidth().focusRequester(focus)
   .onFocusChanged{if(it.isFocused){layers.toCard=null;layers.group=group}}
   .onKeyEvent{e->
    val step=noticeStep(e.nativeKeyEvent.keyCode,onX[0],canDismiss)
    if(step==null||step==NoticeStep.CLEAR_ALL||step==NoticeStep.CLOSE)false
    else{
     if(e.type==KeyEventType.KeyDown)when(step){
      NoticeStep.TO_DISMISS->runCatching{dismissFocus.requestFocus()}
      NoticeStep.TO_CARD->runCatching{focus.requestFocus()}
      else->{}
     }
     true
    }
   }
   // Touch or a mouse: a long press dismisses (the remote reaches Dismiss with Right).
   .tvFocus(onAction?:{},radius=Tv.CardRadius,look=false,onLongClick=onDismiss)
   .padding(start=if(indent)ICON+ICON_GAP+PAD-INDENT else PAD,top=PAD,end=PAD,bottom=PAD),horizontalArrangement=Arrangement.spacedBy(ICON_GAP),verticalAlignment=if(title==null)Alignment.CenterVertically else Alignment.Top){
   if(icon!=null)NoticeIconView(icon)
   Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(2.dp)){
    Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
     if(from.isNotEmpty())Txt(from,Tv.Caption.copy(color=if(needsYou)Tv.Accent else Tv.Muted,fontWeight=FontWeight.SemiBold),Modifier.weight(1f,fill=false))
     if(age!=null)Txt(if(from.isEmpty())age else "· $age",Tv.Caption)
    }
    if(title!=null)Txt(title,Tv.Row.copy(fontWeight=FontWeight.SemiBold))
    if(body.isNotBlank())Txt(body,Tv.Row.copy(color=Tv.Muted),maxLines=2)
    if(more!=null)Txt(more,Tv.Caption,Modifier.padding(top=4.dp))
   }
   // Room for Dismiss, so nothing moves when it shows.
   Spacer(Modifier.width(CLOSE))
  }
  if(onDismiss!=null)Box(Modifier.align(Alignment.CenterEnd).padding(end=PAD-4.dp).size(CLOSE)
   .graphicsLayer{alpha=shown.value;val s=if(xFocused&&!ui.reduced)1.15f else 1f;scaleX=s;scaleY=s}
   .focusRequester(dismissFocus)
   // Only the focused card's Dismiss takes focus, so Up and Down go from card to card.
   .focusProperties{canFocus=rowFocused}
   .onFocusChanged{
    xFocused=it.isFocused;onX[0]=it.isFocused
    if(it.isFocused){layers.toCard={runCatching{focus.requestFocus()}}}
    else if(layers.toCard!=null&&!it.isFocused)layers.toCard=null
   }
   .onKeyEvent{e->
    val step=noticeStep(e.nativeKeyEvent.keyCode,true,true)
    if(step==NoticeStep.TO_CARD){if(e.type==KeyEventType.KeyDown)runCatching{focus.requestFocus()};true}
    else step==NoticeStep.STAY
   }
   .tvFocus(onDismiss,radius=CLOSE/2,look=false,cue=Cue.BACK)
   .clip(CircleShape).background(if(xFocused)Tv.Foreground else Tv.Line),contentAlignment=Alignment.Center){
   GlyphIcon(Glyph.CLOSE,14.dp,if(xFocused)Tv.Background else Tv.Foreground)
  }
 }
}

/** What a card shows at its start: the app's own icon, MyGS's logo for a host's item, or the bell. */
internal sealed interface NoticeIcon{data class App(val pkg:String):NoticeIcon;data object Mygs:NoticeIcon;data object Bell:NoticeIcon}

/** App icons by package, kept while the launcher runs: a card scrolled back in does not load its icon again. */
private val appIcons=android.util.LruCache<String,ImageBitmap>(32)

@Composable
internal fun NoticeIconView(icon:NoticeIcon){
 val context=LocalContext.current
 Box(Modifier.size(ICON).clip(CircleShape).background(Tv.Raised),contentAlignment=Alignment.Center){
  when(icon){
   is NoticeIcon.App->{
    val px=with(LocalDensity.current){ICON.roundToPx()}
    val img by produceState(appIcons.get(icon.pkg),icon.pkg){if(value==null)value=withContext(Dispatchers.IO){
     runCatching{context.packageManager.getApplicationIcon(icon.pkg).toBitmap(px,px).asImageBitmap()}.getOrNull()}?.also{appIcons.put(icon.pkg,it)}}
    img?.let{Image(it,null,Modifier.fillMaxSize())}
   }
   NoticeIcon.Mygs->Image(painterResource(R.drawable.mygs_symbol),"MyGS",Modifier.size(20.dp))
   NoticeIcon.Bell->Image(painterResource(R.drawable.ic_bell_ring),null,Modifier.size(16.dp),colorFilter=ColorFilter.tint(Tv.Foreground))
  }
 }
}

/** How tall the heading's pills are. */
private val PILL_H=HEAD-SHEET_INSET-PAD

/** The card peeking out under a collapsed group. */
internal const val STACK_ALPHA=0.7f
/** The accent edge of a card that needs you. */
internal val NEEDS_YOU_EDGE=1.5.dp

/**
 * A card's flat surface, the long-press menu's: [Tv.Surface] at [Tv.CardRadius], a needs-you card edged in the accent, a
 * collapsed group's second card peeking [peek] below, narrower, and the menu's accent wash at the focus [lift] (read in draw).
 */
private fun Modifier.noticeSurface(peek:androidx.compose.ui.unit.Dp,accent:Boolean,lift:()->Float)=drawWithCache{
 val r=CornerRadius(Tv.CardRadius.toPx());val p=peek.toPx();val i=12.dp.toPx();val h=size.height-p
 val edge=Stroke(NEEDS_YOU_EDGE.toPx());val e=edge.width/2
 onDrawWithContent{
  if(p>0f)drawRoundRect(Tv.Surface,Offset(i,p),Size(size.width-2*i,h),r,alpha=STACK_ALPHA)
  drawRoundRect(Tv.Surface,size=Size(size.width,h),cornerRadius=r)
  if(accent)drawRoundRect(Tv.Accent,Offset(e,e),Size(size.width-2*e,h-2*e),r,style=edge)
  drawContent()
  val v=lift().coerceIn(0f,1f)
  if(v>0f)drawRoundRect(Tv.Accent,size=Size(size.width,h),cornerRadius=r,alpha=ROW_TINT*v,blendMode=BlendMode.Screen)
 }
}

/**
 * A small banner under the bell for a new needs-you item or one to act on; it never takes focus and goes after a few
 * seconds. Never during play (the player replaces this screen) or over the notifications or the search. The same flat
 * card as in the notifications. A question's toast ([QuestionToast]) goes first: the banner waits until it is gone.
 */
@Composable
fun NoticeBanner(app:TvApp,modifier:Modifier){
 val notices=LocalNotices.current
 val queue=remember{BannerQueue(System.currentTimeMillis())}
 val latest=androidx.compose.runtime.rememberUpdatedState(notices)
 var shown by remember{mutableStateOf<Notice?>(null)}
 // Out of sight, behind a question's toast or under something open, a banner keeps its place and its time.
 val waits=app.asks.toast!=null||!bannerRoom(app.nav)||app.saver.since!=null
 LaunchedEffect(notices){
  val now=shown
  if(app.nav.noticesOpen)queue.read(notices)
  // Dealt with elsewhere while it waited out of sight: it is not told any more.
  else if(now==null||waits&&notices.none{it.key==now.key})shown=queue.next(notices)
  else if(!waits)queue.newer(notices,now)?.let{shown=it}
 }
 // Read in the list: no banner comes back as the list closes.
 LaunchedEffect(app.nav.noticesOpen){if(app.nav.noticesOpen){queue.read(latest.value);shown=null}}
 // Its own timer: a change to the list while it shows (a count, another app's post) must not cancel the hiding. The next
 // one that came with it follows.
 LaunchedEffect(shown,waits){if(!waits)shown?.let{delay(bannerMs(it));shown=queue.next(latest.value)}}
 BannerSlide(shown.takeIf{!waits},modifier.width(320.dp),app.ui.reduced){v->
 Row(Modifier.fillMaxWidth().noticeSurface(0.dp,v.needsYou){0f}.padding(14.dp),
  horizontalArrangement=Arrangement.spacedBy(12.dp),verticalAlignment=Alignment.CenterVertically){
  NoticeIconView(v.pkg?.let{NoticeIcon.App(it)}?:NoticeIcon.Mygs)
  Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(2.dp)){
   Txt(v.from,Tv.Caption.copy(color=if(v.needsYou)Tv.Accent else Tv.Muted,fontWeight=FontWeight.SemiBold))
   Txt(v.title,Tv.Row.copy(fontWeight=FontWeight.SemiBold))
  }
 }
 }
}

/** What slides in under the bell while [shown] is set; the last one stays drawn while it slides out. Reduced motion fades. */
@Composable
internal fun <T:Any> BannerSlide(shown:T?,modifier:Modifier,reduced:Boolean,content:@Composable (T)->Unit){
 var last by remember{mutableStateOf<T?>(null)}
 val slide=remember{Animatable(0f)}
 LaunchedEffect(shown){
  if(shown!=null)last=shown
  slide.animateTo(if(shown!=null)1f else 0f,tween(Motion.PEER,easing=Motion.Easing))
  if(shown==null)last=null
 }
 val v=last?:return
 Box(modifier.graphicsLayer{compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha;val t=slide.value;alpha=t;if(!reduced)translationX=(1f-t)*size.width/3f}){content(v)}
}
