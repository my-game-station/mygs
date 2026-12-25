package app.mygs.receiver.tv

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.layout.findRootCoordinates
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.first
import app.mygs.core.settings.*
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig

private val PANEL_WIDTH=400.dp

/**
 * The panel that slides in from the right over a screen (desktop `ui/GamePanel.svelte`): a
 * floating sheet with a title and one list of rows. While it is open the screen behind is
 * dimmed, focus stays inside it and Back closes it first (an open choice list before that); closing puts focus back on the item
 * that opened it (an item registered with [remembered]). MyGS TV: no blur. MyGS Launcher: the screen
 * behind is frosted ([Frost]) as well as dimmed.
 * Place it last in the screen's own Box, so it draws over the rest.
 */
@Composable
fun SidePanel(open:Boolean,title:String,onClose:()->Unit,deferWhenClosed:Boolean=false,content:@Composable ColumnScope.()->Unit){
 val progress=if(deferWhenClosed)panelProgress(open) else null
 if(progress!=null){
  val sliding by remember(progress){derivedStateOf{progress.value>0f}}
  if(!open&&!sliding)return
 }
 val focus=remember{FocusRequester()}
 PanelSheet(open,PANEL_WIDTH,onClose,focus,progress=progress){
  val scroll=rememberScrollState();val scope=rememberCoroutineScope();val focusManager=LocalFocusManager.current
  // Up on the first row and Down on the last show what lies past them: the title, the end of a long description.
  Column(Modifier.focusRequester(focus).onKeyEvent{e->
    val dir=when(e.key){Key.DirectionUp->FocusDirection.Up;Key.DirectionDown->FocusDirection.Down;else->return@onKeyEvent false}
    if(e.type==KeyEventType.KeyDown&&!focusManager.moveFocus(dir))scope.launch{scroll.animateScrollTo(if(dir==FocusDirection.Up)0 else scroll.maxValue)}
    true
   }
   // MyGS Launcher: rows past the sheet's edge fade out, and the last row keeps room below it once scrolled to.
   .then(if(BuildConfig.LAUNCHER)Modifier.edgeFade(16.dp) else Modifier)
   .verticalScroll(scroll).padding(start=14.dp,end=14.dp,top=16.dp,bottom=if(BuildConfig.LAUNCHER)28.dp else 16.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){
   Txt(title,Tv.ItemTitle,Modifier.padding(start=PANEL_HEAD_PAD,bottom=6.dp))
   content()
  }
 }
}

@Composable
private fun panelProgress(open:Boolean)=animateFloatAsState(if(open)1f else 0f,
 if(LocalTvUi.current.reduced)Motion.micro() else Motion.drill(),label="panel")

/**
 * The floating sheet a panel is drawn on, [width] wide at the right: it dims the screen, slides
 * in, keeps focus inside while open and answers Back with [back] (which closes it, or steps back inside first). Focus goes to [focus] when it
 * opens and whenever it is lost inside (a focused row that leaves), or to [rows] when [focus]
 * cannot take it.
 */
@Composable
fun PanelSheet(open:Boolean,width:Dp,back:()->Unit,focus:FocusRequester,rows:FocusRequester?=null,
 progress:androidx.compose.runtime.State<Float>?=null,content:@Composable ColumnScope.()->Unit){
 val nav=LocalNav.current;val ui=LocalTvUi.current
 val isOpen by rememberUpdatedState(open)
 val onBack by rememberUpdatedState(back)
 val slide=progress?:panelProgress(open)
 val leaving by remember(slide){derivedStateOf{slide.value>0f}}
 var held by remember{mutableStateOf(false)}
 // MyGS Launcher: one blurred copy of the screen, taken as the sheet starts to open, fades in with the slide.
 val shelfMenu=LocalShelfGameMenu.current
 val frost=if(BuildConfig.LAUNCHER&&shelfMenu==null)LocalFrost.current else null
 val shown=open||leaving
 if(shelfMenu!=null&&shown){
  val sheet=remember{arrayOfNulls<ShelfGameMenu.OpenSheet>(1)}
  DisposableEffect(shelfMenu){
   val active=shelfMenu.show{slide.value}
   sheet[0]=active
   onDispose{active.verify("closed");active.close();sheet[0]=null}
  }
  if(BuildConfig.DEBUG)LaunchedEffect(shelfMenu,open){
   if(open){
    snapshotFlow{slide.value}.first{it==1f}
    sheet[0]?.verify?.invoke("opened")
   }
  }
 }
 var frosted by remember{mutableStateOf<androidx.compose.ui.graphics.ImageBitmap?>(null)}
 LaunchedEffect(open){if(open&&frost!=null){frosted=null;frosted=frost.snapshot()}}
 // Released once the slide-out ends: about 0.5 MB a panel otherwise kept for the screen's life.
 LaunchedEffect(leaving){if(!leaving)frosted=null}
 val window=remember{FrostSpot()}
 DisposableEffect(open){
  if(!open)return@DisposableEffect onDispose{}
  // Closed while its list was open, the list's close puts this hook back: then it passes Back on.
  val hook={if(isOpen)onBack();isOpen}
  // The screen's own items (a tile that becomes the first one as a filter changes) must not
  // take focus from under the panel.
  nav.onBack=hook;nav.panelOpen=true
  // Closed: the item that opened the panel takes focus again.
  onDispose{if(nav.onBack===hook)nav.onBack=null;nav.panelOpen=false;nav.windowFocus++}
 }
 // The rows arrive a frame after the panel opens, and a focused row may leave (Install, once
 // started): ask until focus is inside again.
 LaunchedEffect(open,held){if(open&&!held)repeat(20){
  runCatching{focus.requestFocus()}
  if(!held)runCatching{rows?.requestFocus()}
  kotlinx.coroutines.delay(30)
 }}
 if(!open&&!leaving)return
 // The dimming reaches past this box (the screen's margins and the tab bar): nothing above clips it.
 // A slide comes from the side the language reads towards.
 val side=if(androidx.compose.ui.platform.LocalLayoutDirection.current==androidx.compose.ui.unit.LayoutDirection.Rtl)-1f else 1f
 // A pointer over the sheet's backdrop cannot drag or click the Shelf beneath it.
 val backdrop=if(shelfMenu!=null)Modifier.pointerInput(Unit){detectTapGestures{}} else Modifier
  .onGloballyPositioned{c->val p=c.positionInWindow();val r=c.findRootCoordinates().size;window.x=p.x;window.y=p.y;window.w=r.width;window.h=r.height}
  .drawBehind{
   val f=frosted
   if(f!=null&&window.w>0)drawImage(f,srcOffset=androidx.compose.ui.unit.IntOffset.Zero,srcSize=androidx.compose.ui.unit.IntSize(f.width,f.height),
    dstOffset=androidx.compose.ui.unit.IntOffset(-window.x.toInt(),-window.y.toInt()),dstSize=androidx.compose.ui.unit.IntSize(window.w,window.h),
    alpha=slide.value,filterQuality=androidx.compose.ui.graphics.FilterQuality.Low)
   drawRect(Tv.Background.copy(alpha=(if(frost!=null)FROST_DIM else 0.66f)*slide.value),Offset(-size.width,-size.height),Size(size.width*3,size.height*3))
  }
 Box(Modifier.fillMaxSize().then(backdrop)){
  Column(Modifier.align(Alignment.CenterEnd).width(width).fillMaxHeight().padding(bottom=Tv.SafeY)
   .graphicsLayer{if(ui.reduced)alpha=slide.value else translationX=side*(1f-slide.value)*(size.width+Tv.SafeX.toPx())}
   .clip(RoundedCornerShape(Tv.CardRadius)).background(Tv.Surface).border(1.dp,Tv.Foreground.copy(alpha=PANEL_EDGE),RoundedCornerShape(Tv.CardRadius))
   // Open, focus stays inside; sliding out, its rows are still there and must not take focus back.
   .focusProperties{onExit={if(isOpen)cancelFocusChange()};onEnter={if(!isOpen)cancelFocusChange()}}.focusGroup()
   .onFocusChanged{held=it.hasFocus}){
   // A choice row's list draws over the sheet and stays inside it; closing the panel closes the list.
   SettingMenuHost(Modifier.fillMaxSize()){
    val menu=LocalSettingMenu.current
    LaunchedEffect(open){if(!open)menu?.close(focus=false)}
    Column(Modifier.fillMaxSize(),content=content)
   }
  }
 }
}

/** Where the sheet's box sits in the window, for drawing the frosted screen behind it: not state, read in draw only. */
private class FrostSpot{var x=0f;var y=0f;var w=0;var h=0}
/** The hairline around a side panel: [Tv.Foreground] this faint. */
internal const val PANEL_EDGE=0.12f

/**
 * One panel row: label left, value right, one line. A or OK runs [onClick].
 * Read-only rows take focus so the list can scroll to them.
 */
@Composable
fun PanelRow(label:String,modifier:Modifier=Modifier,ink:Color=Tv.Foreground,cue:Cue=Cue.NAVIGATE,onClick:(()->Unit)?=null,trailing:@Composable RowScope.()->Unit={})=MarqueeRow(modifier){modifier->
 Row(modifier.fillMaxWidth().heightIn(min=PANEL_ROW).tvFocus(onClick,radius=Tv.ControlRadius,grow=TvControls.rowGrow,cue=cue,kind=FocusLook.ROW)
  .clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Raised).padding(horizontal=PANEL_ROW_PAD),verticalAlignment=Alignment.CenterVertically){
  Txt(label,Tv.Row.copy(color=ink),Modifier.weight(1f))
  Spacer(Modifier.width(10.dp))
  trailing()
 }
}
/** A panel row's height: tighter than a settings row, still a couch-sized target. */
private val PANEL_ROW=40.dp
/** A panel row's text inset: the title starts on the same line. */
private val PANEL_ROW_PAD=12.dp
/** Where the panel title and section headings start: on the row text in MyGS Launcher, MyGS TV's own 6 dp. */
private val PANEL_HEAD_PAD get()=if(BuildConfig.LAUNCHER)PANEL_ROW_PAD else 6.dp

/** A row that shows a value, and runs [onClick] when it has one. */
@Composable
fun PanelValue(label:String,value:String,modifier:Modifier=Modifier,ink:Color=Tv.Muted,onClick:(()->Unit)?=null)=
 PanelRow(label,modifier,onClick=onClick){Txt(value,Tv.Row.copy(color=ink),Modifier.widthIn(max=200.dp))}
