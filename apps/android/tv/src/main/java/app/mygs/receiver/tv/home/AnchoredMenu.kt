package app.mygs.receiver.tv

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import app.mygs.ui.Cue
import kotlinx.coroutines.launch
import app.mygs.ui.SwitchKnob

/**
 * One choice of an anchored menu. [switch] draws an on or off switch at its end; [stays] runs it without closing the
 * menu; [divider] draws a line above it; [accent] inks it in the accent colour.
 */
class MenuChoice(val label:String,val icon:Int,val danger:Boolean=false,val switch:Boolean?=null,val stays:Boolean=false,
 val divider:Boolean=false,val accent:Boolean=false,val run:()->Unit)

private val MENU_W=280.dp
private val MENU_GAP=28.dp
/** The highest a menu's top goes: under the tab bar (its inset, [BAR_TOP_CUT] nearer the top, and its row) and a gap, so it never covers the bar. */
private val MENU_TOP=Tv.SafeY-BAR_TOP_CUT+BAR_H+12.dp
/** The panel's inset around its options, and each option's inset around its icon: the icon sits as far from the option's side as from its top. */
private val MENU_PAD=8.dp
private val OPTION_H=48.dp
private val OPTION_GAP=4.dp
private val ICON=20.dp
private val ICON_INSET=(OPTION_H-ICON)/2
/** A line over a choice set apart ([MenuChoice.divider]), with room above and below it. */
private val DIVIDER_ROOM=8.dp

/**
 * A menu's confirm keys: only a press that went down in the menu picks a choice. The repeats and the release of the
 * press that opened it (a hold on its tile, [HoldPress]) are swallowed, so holding on never runs the first choice.
 */
class MenuKeyGate{
 private var seen=false
 /** True when the menu's choices may have the key: [down] or up, [repeat] its repeat count. */
 fun pass(down:Boolean,repeat:Int):Boolean{
  if(down){if(repeat==0)seen=true;return repeat==0}
  val was=seen;seen=false;return was
 }
}

/** Where an anchored menu goes: its top left ([x], [y]), its [side] of the tile, and the tile centre's height within it ([originY], 0 to 1) for its grow. */
data class MenuPlace(val x:Float,val y:Float,val side:MenuSide,val originY:Float)

/**
 * Places a menu [menuW] by [menuH] beside [lifted], the tile as drawn lifted: [gap] from its side, vertically centred on
 * it where the screen ([screenW] by [screenH]) has room, else held no higher than [top] or [gap] inside the screen's bottom.
 */
fun placeMenu(lifted:Rect,menuW:Float,menuH:Float,screenW:Float,screenH:Float,gap:Float,top:Float=gap):MenuPlace{
 val side=menuSide(lifted.left,lifted.right,menuW,screenW,gap)
 val x=if(side==MenuSide.RIGHT)lifted.right+gap else lifted.left-gap-menuW
 val y=(lifted.center.y-menuH/2).coerceIn(top,(screenH-menuH-gap).coerceAtLeast(top))
 return MenuPlace(x,y,side,((lifted.center.y-y)/menuH).coerceIn(0f,1f))
}

/** The maximum lift to clear when placing a menu beside the real tile. */
fun heldScale(lift:FocusLook,reduced:Boolean)=if(reduced||!lift.shadow)1f else lift.scale

/** A [rect] grown by [scale] about its centre. */
fun Rect.lifted(scale:Float)=Rect(center.x-width*scale/2,center.y-height*scale/2,center.x+width*scale/2,center.y+height*scale/2)

/** An anchored menu's height for [n] options: the panel's insets, the options and the gaps between them. */
fun menuHeight(n:Int,option:Float,gap:Float,pad:Float)=2*pad+n*option+(n-1).coerceAtLeast(0)*gap

/**
 * The Home menu grows from the side of its item. The real item keeps its lift while the
 * surrounding Home layers are frosted. B, Back or tapping outside closes it, then a choice runs.
 */
@Composable
internal fun AnchoredMenu(app:TvApp,anchor:Rect,anchorId:String,choices:List<MenuChoice>,lift:FocusLook=FocusLook.TILE,title:String="",onClosed:()->Unit){
 val open=remember{Animatable(0f)}
 val scope=rememberCoroutineScope()
 val spec=tween<Float>(if(app.ui.reduced)Motion.MICRO else Motion.PEER,easing=Motion.Easing)
 val first=remember{FocusRequester()}
 // Whether a choice holds focus, and whether the menu is already going: not state, nothing recomposes on them.
 val state=remember{BooleanArray(2)}
 // A key still held from the tile (or its release) never picks a choice.
 val gate=remember{MenuKeyGate()}
 fun close(then:()->Unit={}){if(state[1])return;state[1]=true;scope.launch{open.animateTo(0f,spec);onClosed();then()}}
 val frost=LocalHomeFrost.current
 DisposableEffect(frost,anchorId){
  val clear=frost?.show(anchorId){open.value}
  onDispose{clear?.invoke()}
 }
 LaunchedEffect(Unit){open.animateTo(1f,spec)}
 // Focus the first choice, and again once the first direction key leaves touch mode (a touch long press opens it with nothing focusable).
 val inputMode=LocalInputModeManager.current.inputMode
 LaunchedEffect(inputMode){
  if(inputMode==InputMode.Keyboard)repeat(10){if(state[0])return@LaunchedEffect;runCatching{first.requestFocus()};kotlinx.coroutines.delay(30)}
 }
 DisposableEffect(Unit){
  val hook={close();true}
  app.nav.onBack=hook;app.nav.panelOpen=true
  onDispose{if(app.nav.onBack===hook)app.nav.onBack=null;app.nav.panelOpen=false}
 }
 val density=LocalDensity.current
 val panelShape=remember{RoundedCornerShape(Tv.CardRadius)}
 BoxWithConstraints(Modifier.fillMaxSize()){
  val screenW=with(density){maxWidth.toPx()};val screenH=with(density){maxHeight.toPx()}
  Box(Modifier.fillMaxSize().pointerInput(Unit){detectTapGestures{app.ui.cue(Cue.BACK);close()}})
  val lifted=anchor.lifted(heldScale(lift,app.ui.reduced))
  if(title.isNotBlank())Box(Modifier.offset{IntOffset(lifted.left.toInt(),lifted.bottom.toInt()+14.dp.roundToPx())}
   .width(with(density){lifted.width.toDp()}).graphicsLayer{alpha=open.value},contentAlignment=Alignment.TopCenter){
   StartupText(title,Tv.Row.copy(color=Tv.Foreground,fontWeight=androidx.compose.ui.text.font.FontWeight.SemiBold),TextLift)
  }
  // The menu, growing out of the item's side.
  val place=with(density){placeMenu(lifted,MENU_W.toPx(),menuHeight(choices.size,OPTION_H.toPx(),OPTION_GAP.toPx(),MENU_PAD.toPx())+choices.count{it.divider}*(DIVIDER_ROOM*2+1.dp).toPx(),screenW,screenH,MENU_GAP.toPx(),MENU_TOP.toPx())}
  Column(Modifier.offset{IntOffset(place.x.toInt(),place.y.toInt())}.width(MENU_W)
   .graphicsLayer{val t=open.value;alpha=t;val s=0.85f+0.15f*t;scaleX=s;scaleY=s
    transformOrigin=TransformOrigin(if(place.side==MenuSide.RIGHT)0f else 1f,place.originY)}
   // A tap between the options is not a tap outside.
   .pointerInput(Unit){detectTapGestures{}}
   .background(Tv.Surface,panelShape).padding(MENU_PAD)
   .onFocusChanged{state[0]=it.hasFocus}
   .onPreviewKeyEvent{e->
    if(!confirmKey(e.key)||(e.type!=KeyEventType.KeyDown&&e.type!=KeyEventType.KeyUp))false
    else !gate.pass(e.type==KeyEventType.KeyDown,e.nativeKeyEvent.repeatCount)
   }
   .focusProperties{onExit={cancelFocusChange()}}.focusGroup(),verticalArrangement=Arrangement.spacedBy(OPTION_GAP)){
   choices.forEachIndexed{i,c->
    if(c.divider)Box(Modifier.padding(vertical=DIVIDER_ROOM).fillMaxWidth().height(1.dp).background(Tv.Line))
    Box(Modifier.fillMaxWidth().height(OPTION_H).then(if(i==0)Modifier.focusRequester(first) else Modifier)
     .tvFocus({if(c.stays)c.run() else close(c.run)},radius=Tv.ControlRadius,grow=0f,kind=FocusLook.ROW).padding(horizontal=ICON_INSET),
     contentAlignment=Alignment.CenterStart){
     val ink=if(c.danger)Tv.Danger else if(c.accent)Tv.Accent else Tv.Foreground
     Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(ICON_INSET)){
      androidx.compose.foundation.Image(androidx.compose.ui.res.painterResource(c.icon),null,Modifier.size(ICON),colorFilter=androidx.compose.ui.graphics.ColorFilter.tint(ink))
      Txt(c.label,Tv.Row.copy(color=ink),Modifier.weight(1f))
      c.switch?.let{SwitchKnob(it)}
     }
    }
   }
  }
 }
}
