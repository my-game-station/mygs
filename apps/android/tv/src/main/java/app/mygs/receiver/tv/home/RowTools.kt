package app.mygs.receiver.tv

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.Easing
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.layout.layout
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.ui.draw.drawBehind
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import kotlinx.coroutines.flow.collectLatest
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import app.mygs.ui.R
import app.mygs.ui.tr
import app.mygs.ui.Cue

// MyGS Launcher's row tools: Left on a row's first item opens a small
// column of tools at the row's start, and the row slides over to make room. Apps: Search, Show hidden, Reorder. Games: Search,
// Filter, Sort.

/** What the system search looks through: a row's Search tool narrows it to that row's kind ([TvNav.searchScope]). */
enum class SearchScope { ALL, APPS, GAMES }

/**
 * One row tool: a Lucide drawable [icon] (R.drawable.ic_search, ic_sliders_horizontal, ic_arrow_left_right,
 * ic_arrow_up_down), a one-word [label] and what A runs. [onClick] gets the tool's bounds in the root, so what it opens
 * grows out of the tool (an [AnchoredMenu] anchor, or [TvNav.searchFrom]).
 */
data class RowTool(@DrawableRes val icon:Int,val label:String,val onClick:(from:Rect)->Unit)

/** The width of the [RowTools] column. */
val ROW_TOOLS_W=152.dp
/** How far a row slides while its tools are open ([rowToolsShift]): the column and a gap. */
val ROW_TOOLS_SHIFT=ROW_TOOLS_W+16.dp
/** How far a row slides: none, or its tools' width. */
fun rowToolsOffset(open:Boolean)=if(open)ROW_TOOLS_SHIFT else 0.dp

/**
 * Left on a row's first item: only a fresh press opens the tools. A held key's repeat or long
 * press stops on the item, and so does a fresh-looking press while the hold that brought focus here was never released
 * (a remote that sends its repeats late, or as new presses).
 */
fun opensRowTools(repeat:Int,longPress:Boolean,heldOnArrival:Boolean,releasedSince:Boolean)=repeat==0&&!longPress&&(!heldOnArrival||releasedSince)

/** [opensRowTools] for one row's first item: [arrived] as focus lands on it, [opens] on its Left. */
class ToolsGate{
 private var heldOnArrival=false;private var upsAtArrival=0
 /** [held]: a direction key is down now ([TvUi.directionHeld]); [ups]: direction releases so far ([TvUi.directionUps]). */
 fun arrived(held:Boolean,ups:Int){heldOnArrival=held;upsAtArrival=ups}
 fun opens(repeat:Int,longPress:Boolean,ups:Int)=opensRowTools(repeat,longPress,heldOnArrival,ups>upsAtArrival)
 fun opens(ui:TvUi,e:android.view.KeyEvent)=opens(e.repeatCount,e.flags and android.view.KeyEvent.FLAG_LONG_PRESS!=0,ui.directionUps)
}

/** The three dots before a row's first item: dim, brighter while the item has focus, drawn by the tools while they morph. */
internal const val DOTS_REST=0.3f
internal const val DOTS_LIT=0.85f
fun toolDotsAlpha(focused:Boolean,open:Boolean)=when{open->0f;focused->DOTS_LIT;else->DOTS_REST}

/** The Search tool for a row: opens the system search over [scope], grown out of the tool. */
fun searchTool(app:TvApp,scope:SearchScope)=RowTool(R.drawable.ic_search,tr("Search")){from->
 // The row's own effect gives focus back to its tools when the search closes; the shell's restore would take the
 // row's last item instead and close them.
 app.nav.lastFocused=null
 app.nav.searchFrom=from;app.nav.searchScope=scope;app.nav.searchOpen=true
}

/** Where Up or Down moves in a column of [count] tools from [at]: null at an end (no wrap). */
fun rowToolStep(count:Int,at:Int,down:Boolean):Int?{val next=if(down)at+1 else at-1;return if(next in 0 until count)next else null}

/**
 * The column of [tools] at a row's start, [ROW_TOOLS_W] wide, in the top bar's plain focus look: focus scales a tool and
 * whitens its icon and label with a shadow, with no pill. Up and Down move between the tools and stop at the ends, so
 * focus stays in the column. Right (Left in a right-to-left language) and B call [onExitRight]: the caller closes the
 * column and puts focus back on the item it came from. [firstFocus] goes on the first tool: request it once the
 * column is composed. Compose it while [ToolsMorph.shown]: each of the row's dots grows into its tool and back
 * ([ToolItem]); while closing the tools take no focus and no click. Keep it composed while closed: Left then only flips
 * state, and a closed column is not placed, so it draws nothing, takes no touch and is hidden from accessibility. Place
 * it with its start at [Tv.ContentStart], centred on the tiles.
 */
@Composable
fun RowTools(app:TvApp,tools:List<RowTool>,morph:ToolsMorph,modifier:Modifier=Modifier,onExitRight:()->Unit,firstFocus:FocusRequester){
 val nav=app.nav
 val leave by rememberUpdatedState(onExitRight)
 val rtl=LocalLayoutDirection.current==LayoutDirection.Rtl
 // Open and closed are never read here: Left, Right and B recompose none of the column ([ToolsMorph.open] is read in
 // the focus phase, the draw and the click). A closed column is not placed, which also keeps it out of accessibility.
 val shade=LocalRowShade.current
 val requesters=remember(tools.size,firstFocus){List(tools.size){i->if(i==0)firstFocus else FocusRequester()}}
 val at=remember{intArrayOf(0)}
 // B goes back to the row while focus is in the column: the screen's own Back hook is put back once it leaves.
 val back=remember{arrayOfNulls<(()->Boolean)?>(1)}
 val mine=remember{{leave();true}}
 DisposableEffect(Unit){onDispose{if(nav.onBack===mine)nav.onBack=back[0]}}
 // A tool's menu closed: focus back on the tool it opened from ([ToolsMorph.focusTool]).
 val refocus=remember(requesters){{runCatching{requesters[at[0]].requestFocus()}.getOrDefault(false)}}
 SideEffect{morph.focusTool=refocus}
 // Placed only while shown: closed and at rest it is measured but neither drawn nor hit by touch.
 Row(Modifier.layout{m,c->val p=m.measure(c);layout(p.width,p.height){if(morph.shown)p.place(0,0)}}
  .then(modifier)
  .onFocusChanged{
   if(it.hasFocus&&nav.onBack!==mine){back[0]=nav.onBack;nav.onBack=mine}
   else if(!it.hasFocus&&nav.onBack===mine)nav.onBack=back[0]
  }
  // The remote's Back closes the column on its release; left to Compose it would be spent as a focus exit.
  .onKeyEvent{e->
   if(e.key!=Key.Back)false
   else{if(e.type==KeyEventType.KeyUp&&!e.nativeKeyEvent.isCanceled){app.ui.cue(Cue.BACK);leave()};true}
  },verticalAlignment=Alignment.Top){
 Column(Modifier.width(ROW_TOOLS_W)
  .onKeyEvent{e->
   val down=e.type==KeyEventType.KeyDown
   when(e.key){
    Key.DirectionUp,Key.DirectionDown->{
     if(down)rowToolStep(tools.size,at[0],e.key==Key.DirectionDown)?.let{runCatching{requesters[it].requestFocus()}}
     true
    }
    Key.DirectionLeft,Key.DirectionRight->{
     // Toward the row: back to the row.
     if(down&&(e.key==Key.DirectionRight)!=rtl)leave()
     true
    }
    else->false
   }
  },
  verticalArrangement=Arrangement.spacedBy(TOOL_GAP)){
  tools.forEachIndexed{i,tool->ToolItem(tool,i,tools.size,morph,rtl,app.ui.reduced,shade,
   Modifier.focusProperties{canFocus=morph.takesFocus}.focusRequester(requesters[i]).onFocusChanged{if(it.isFocused)at[0]=i})}
 }
 }
}

/**
 * The dots morphing into the tools: one [p] for the row, 0 at the dots and 1 at the tools, run at
 * the row's slide ([rowToolsShift]) so both move in step. [open] is the caller's state, read in effects and draws.
 */
class ToolsMorph(val open:()->Boolean,start:Float){
 val p=Animatable(start)
 /** The tools take focus and clicks only while open: closed, or closing, they are out of reach. */
 val takesFocus get()=open()
 /** Focuses the tool focused last, set by [RowTools]: false while closed or not yet composed. */
 internal var focusTool:()->Boolean={false}
 /** The first item has focus: the dots brighten ([toolDotsAlpha]). */
 internal val lit=mutableStateOf(false)
 /** The tools are placed: open, or still morphing back into the dots. Changes only at the ends of a morph. */
 val shown by derivedStateOf{open()||p.value>0f}
 /** The dots are drawn by the first item now: closed and at rest. Derived: the item's draw changes at a morph's ends only. */
 val dotsOnItem by derivedStateOf{!open()&&p.value==0f}
}

/** A row's [ToolsMorph]: its progress follows [open] at the row slide's pace (a short crossfade with reduce motion). */
@Composable
fun rememberToolsMorph(open:()->Boolean):ToolsMorph{
 val ui=LocalTvUi.current
 val m=remember{ToolsMorph(open,androidx.compose.runtime.snapshots.Snapshot.withoutReadObservation{if(open())1f else 0f})}
 LaunchedEffect(m){
  androidx.compose.runtime.snapshotFlow{m.open()}.collectLatest{o->
   m.p.toolsTo(if(o)1f else 0f,ui.reduced)
  }
 }
 return m
}

// The morph's maths, in any one unit (px in the draw). Each tool's frame is measured from its own centre, along the
// start axis (mirrored in a right-to-left language by the caller).
/** Dot [i] of [n], from the column's centre: [step] apart. */
fun toolDotY(i:Int,n:Int,step:Float)=(i-(n-1)/2f)*step
/** Tool [i] of [n]'s centre, from the column's centre: [h] tall, [gap] apart. */
fun toolCentreY(i:Int,n:Int,h:Float,gap:Float)=i*(h+gap)+h/2-(n*h+(n-1)*gap)/2
fun morphLerp(from:Float,to:Float,t:Float)=from+(to-from)*t
/** How far the shape has travelled and grown: with reduce motion it stays a dot and fades (a crossfade in place). */
fun shapeMove(p:Float,reduced:Boolean)=if(reduced)0f else p
/** How far the icon and label have travelled and grown: with reduce motion they fade in at their place. */
fun contentMove(p:Float,reduced:Boolean)=if(reduced)1f else p
/** The shape's corner: the dot's radius growing to the tool's, never past half its short side (a circle while small). */
fun morphCorner(dotR:Float,toolR:Float,w:Float,h:Float,m:Float)=minOf(morphLerp(dotR,toolR,m),minOf(w,h)/2)
/** The shape fades as it grows: the dot's own alpha at 0, gone at the tools, so the tools stay flat. */
fun morphShapeAlpha(dot:Float,p:Float)=dot*(1f-p)
/** The icon and label start this small, at the dot's centre. */
internal const val TOOL_FROM=0.2f
fun morphContentScale(m:Float)=morphLerp(TOOL_FROM,1f,m)

/**
 * One tool, [i] of [n]: icon and label, white with a soft shadow while focused, muted otherwise. Behind it, its dot grows
 * into a plate the tool's size and fades, travelling from the dot to the tool, while the icon and label scale in from
 * the dot's centre. All in the draw phase: the item keeps its place in the column.
 */
@Composable
private fun ToolItem(tool:RowTool,i:Int,n:Int,morph:ToolsMorph,rtl:Boolean,reduced:Boolean,shade:()->Float,modifier:Modifier){
 val frost=LocalHomeFrost.current
 val keep={frost?.anchor=="tool:${tool.icon}"}
 val softened=frost?.run{Modifier.aroundMenu(keep,outset=24.dp)}?:Modifier
 var focused by remember{mutableStateOf(false)}
 val lit=focused||keep()
 val place=remember{arrayOfNulls<LayoutCoordinates>(1)}
 val dir=if(rtl)-1f else 1f
 // Measured outside the morph's layer: a menu or the search opened mid-morph grows out of the tool's resting place.
 Row(Modifier.onGloballyPositioned{place[0]=it}.then(softened).drawBehind{
   val p=morph.p.value
   if(morph.dotsOnItem)return@drawBehind
   val a=morphShapeAlpha(if(morph.open())DOTS_LIT else toolDotsAlpha(morph.lit.value,false),p)*(1f-shade())
   if(a<=0f)return@drawBehind
   val m=shapeMove(p,reduced)
   // The dot, from this tool's centre: the column starts TOOL_DOTS_GAP past it.
   val ds=-TOOL_DOTS_GAP.toPx()-size.width/2;val dy=toolDotY(i,n,DOT_STEP.toPx())-toolCentreY(i,n,TOOL_H.toPx(),TOOL_GAP.toPx())
   val d=2*DOT_R.toPx();val w=morphLerp(d,size.width,m);val h=morphLerp(d,size.height,m)
   val cx=size.width/2+dir*morphLerp(ds,0f,m);val cy=size.height/2+morphLerp(dy,0f,m)
   val r=morphCorner(DOT_R.toPx(),Tv.ControlRadius.toPx(),w,h,m)
   drawRoundRect(Tv.Foreground.copy(alpha=a),Offset(cx-w/2,cy-h/2),Size(w,h),CornerRadius(r))
  }.graphicsLayer{
   val p=morph.p.value;val m=contentMove(p,reduced)
   val ds=-TOOL_DOTS_GAP.toPx()-size.width/2;val dy=toolDotY(i,n,DOT_STEP.toPx())-toolCentreY(i,n,TOOL_H.toPx(),TOOL_GAP.toPx())
   translationX=dir*ds*(1f-m);translationY=dy*(1f-m)
   val s=morphContentScale(m);scaleX=s;scaleY=s
   // Modulated: no offscreen layer per tool.
   alpha=p;compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.ModulateAlpha
  }.then(modifier).onFocusChanged{focused=it.isFocused}
  .tvFocus({if(morph.open())tool.onClick(place[0]?.takeIf{it.isAttached}?.boundsInRoot()?:Rect.Zero)},radius=Tv.ControlRadius,grow=0.08f,kind=FocusLook.PLAIN,holdLook=if(frost!=null)keep else null)
  .height(TOOL_H).padding(horizontal=8.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
  Box{
   // The icon's shadow fades in its own draw: a layer with alpha would cost an offscreen pass every frame the tool is lit.
   if(lit)Image(painterResource(tool.icon),null,Modifier.size(18.dp).offset(0.dp,2.dp),alpha=0.55f,colorFilter=ColorFilter.tint(Color.Black))
   Image(painterResource(tool.icon),null,Modifier.size(18.dp),colorFilter=ColorFilter.tint(if(lit)Tv.Foreground else Tv.Muted))
  }
  StartupText(tool.label,Tv.Row.copy(color=if(lit)Tv.Foreground else Tv.Muted),if(lit)TextLift else null)
 }
}
private val TOOL_H=36.dp
private val TOOL_GAP=6.dp

/**
 * Slides a row over to make room for its [RowTools] while [open], and back once closed: a move, not a morph. [open] is
 * read in an effect and the slide in the draw phase, so opening the tools recomposes nothing around the
 * row. Put it on the row (or its items), not on the column.
 */
@Composable
fun Modifier.rowToolsShift(open:()->Boolean):Modifier{
 val ui=LocalTvUi.current
 val rtl=LocalLayoutDirection.current==LayoutDirection.Rtl
 val t=remember{Animatable(androidx.compose.runtime.snapshots.Snapshot.withoutReadObservation{rowToolsOffset(open()).value})}
 LaunchedEffect(Unit){
  androidx.compose.runtime.snapshotFlow{rowToolsOffset(open()).value}.collectLatest{d->
   t.slideRowTools(d,ui.reduced)
  }
 }
 return graphicsLayer{translationX=(if(rtl)-1f else 1f)*t.value.dp.toPx()}
}

internal suspend fun Animatable<Float,AnimationVector1D>.slideRowTools(to:Float,reduced:Boolean){
 if(reduced)snapTo(to) else toolsTo(to,false)
}

/**
 * The open's curve (round 7 on the TV): the shared [Motion.Easing] covers half the way in its first 50 ms, so the dots
 * were never seen moving. A standard ease-in-out shows them travel and grow through the first third. Closing keeps
 * [Motion.Easing].
 */
internal val TOOLS_OPEN_EASING=CubicBezierEasing(0.4f,0f,0.2f,1f)
fun toolsEasing(opening:Boolean):Easing=if(opening)TOOLS_OPEN_EASING else Motion.Easing
/** The longest step one frame may play ([toolsTo]): a long frame on the TV slows the morph, never skips it. */
internal const val TOOLS_FRAME_CAP_NS=50_000_000L
/** Time played after a frame [dt] nanoseconds after the last one: at most [TOOLS_FRAME_CAP_NS]. */
fun toolsPlayed(played:Long,dt:Long)=played+minOf(dt,TOOLS_FRAME_CAP_NS)
/**
 * The morph and the row slide run to [to] on one curve and one clock, both ways. Each frame plays at most
 * [TOOLS_FRAME_CAP_NS] (round 9 on the TV: the close's first frame, with focus moving to the app, ran past the whole
 * close, so a tween jumped from the tools to the dots in one frame). The first frame is waited out and the next plays
 * nothing: the long frame that starts the open or the close ends between them, so it eats none of the morph (capped
 * alone it still played 50 ms, about half the close's curve, in one step).
 */
internal suspend fun Animatable<Float,AnimationVector1D>.toolsTo(to:Float,reduced:Boolean){
 val from=value
 if(from==to)return
 val easing=if(reduced)Motion.Easing else toolsEasing(to>from)
 val dur=(if(reduced)Motion.MICRO else Motion.DRILL)*1_000_000f*(kotlin.coroutines.coroutineContext[androidx.compose.ui.MotionDurationScale]?.scaleFactor?:1f)
 var played=0L;var last=-1L
 withFrameNanos{}
 while(played<dur){
  val t=withFrameNanos{it}
  if(last>=0)played=toolsPlayed(played,t-last);last=t
  snapTo(morphLerp(from,to,easing.transform(minOf(1f,played/dur))))
 }
 snapTo(to)
}

/**
 * The three dots before a row's first item, [gap] from its start edge: they say the row's
 * tools lie past it ([toolDotsAlpha]). Drawn behind the item while [morph] is closed and at rest; from the first move on
 * the tools draw them as they grow ([ToolItem]). Read in the draw phase only; [shade] dims them with the row.
 */
@Composable
fun Modifier.toolDots(morph:ToolsMorph,gap:androidx.compose.ui.unit.Dp,shade:()->Float={0f}):Modifier{
 val rtl=LocalLayoutDirection.current==LayoutDirection.Rtl
 return onFocusChanged{morph.lit.value=it.isFocused}.drawBehind{
  val a=toolDotsAlpha(morph.lit.value,!morph.dotsOnItem)*(1f-shade())
  if(a<=0f)return@drawBehind
  val x=if(rtl)size.width+gap.toPx() else -gap.toPx();val step=DOT_STEP.toPx();val r=DOT_R.toPx();val y=size.height/2
  for(i in -1..1)drawCircle(Tv.Foreground.copy(alpha=a),r,Offset(x,y+i*step))
 }
}
/**
 * The dots stand halfway between the screen's edge and the content start: this far before the tools' column and the first item's lifted edge.
 */
val TOOL_DOTS_GAP=Tv.ContentStart/2
private val DOT_R=2.5.dp
private val DOT_STEP=9.dp
