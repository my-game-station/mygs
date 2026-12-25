package app.mygs.ui

import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.LayoutDirection
import app.mygs.core.library.towardsEnd
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.util.lerp
import app.mygs.core.settings.*

// The desktop's setting rows (Row, Choice, Slider, Switch, Group and their
// key rules), shared by the TV and the phone. Each app provides
// [LocalControls]: its sizes, cues, focus look and Back. A choice row opens its list when the
// screen is wrapped in [SettingMenuHost]. Keys work as on the TV; a tap does what A does and a
// finger drags a slider.

/** The sizes and type of the setting controls: the TV's 10-foot ones or the phone's. */
class ControlSizes(
 val rowHeight:Dp,val rowPadding:Dp,val rowGrow:Float,val radius:Dp,val cardRadius:Dp,
 /** Row labels and values, a section's heading, the information column's title, text and facts. */
 val row:TextStyle,val section:TextStyle,val infoTitle:TextStyle,val infoText:TextStyle,val caption:TextStyle,val hint:TextStyle,
 val sectionIcon:Dp,val choiceMax:Dp,val linkMax:Dp,val sliderWidth:Dp,val sliderValue:Dp,
 val switchWidth:Dp,val switchHeight:Dp,val knob:Dp,val menuItem:Dp,val logo:Dp,
 /** A category as a card ([homeItem] tall) and as a rail entry ([railItem] tall). */
 val homeItem:Dp,val railItem:Dp,
)

/**
 * What the controls ask of their app. [focus] puts the app's focus look and A or a tap on an
 * item; [text] draws one label (the TV's scrolls inside a focused row: [marquee]). [bindBack]
 * runs while a list is open: it routes Back to its argument (true puts focus back on the row) and
 * returns what undoes that, told whether the list is still open.
 */
class Controls(
 val sizes:ControlSizes,
 val cue:(Cue)->Unit,
 val reduced:()->Boolean,
 val focus:@Composable (Modifier,(()->Unit)?,Dp,Float,Cue)->Modifier,
 val marquee:@Composable (Modifier,@Composable (Modifier)->Unit)->Unit,
 val text:@Composable (String,TextStyle,Modifier,Int)->Unit,
 val bindBack:(close:(Boolean)->Unit)->((Boolean)->Unit),
 val device:String,
)
val LocalControls=staticCompositionLocalOf<Controls>{error("Controls not provided")}

/**
 * The one tap handler: a tap plays [cue] and runs [onTap], so no screen can forget the sound.
 * A null [cue] is for an action that plays its own cue, for a tap and a key alike.
 */
@Composable
fun Modifier.tap(cue:Cue?=Cue.CONFIRM,onTap:()->Unit):Modifier {
 val c=LocalControls.current;val sound by rememberUpdatedState(cue);val now by rememberUpdatedState(onTap)
 return pointerInput(Unit){detectTapGestures{sound?.let(c.cue);now()}}
}
/** Draws a paired page's action and read-only rows in the app's row style. */
val LocalPageRow = staticCompositionLocalOf<@Composable (
    label: String, modifier: Modifier, ink: Color, cue: Cue, onClick: (() -> Unit)?,
    trailing: @Composable RowScope.() -> Unit,
) -> Unit> {
    { l, m, i, c, o, t -> SettingRow(l, m, o, c, ink = i, value = t) }
}

/** A row's fill: the surface on a screen, raised on a sheet that is itself the surface. */
val LocalRowFill=staticCompositionLocalOf{MygsColors.Surface}

/** The highlight of a focused row, menu option or list line: the accent at this alpha (the TV's row focus look and the choice list share it). */
const val ROW_TINT=0.3f
// The next six are in assets/theme.json as list.* and switch.*, for the desktop.
/** The background's colour at this alpha over the page behind an open choice list. */
const val LIST_DIM=0.4f
val LIST_EDGE=1.dp
val LIST_EDGE_INK=MygsColors.Line
val SWITCH_ON=MygsColors.Accent
val SWITCH_OFF=MygsColors.Line
val SWITCH_KNOB=MygsColors.Foreground

private val Easing=CubicBezierEasing(0.22f,0.8f,0.24f,1f)

@Composable
internal fun CText(text:String,style:TextStyle,modifier:Modifier=Modifier,maxLines:Int=1)=LocalControls.current.text(text,style,modifier,maxLines)

/** A Lucide icon from the drawables; [tint] null keeps the drawable's own colours (a logo). */
@Composable
fun SettingIcon(res:Int,size:Dp=20.dp,tint:Color?=MygsColors.Muted,modifier:Modifier=Modifier)=
 Image(painterResource(res),null,modifier.size(size),colorFilter=tint?.let{ColorFilter.tint(it)})

/** A section's heading: its icon and name, as the desktop's groups. */
@Composable
fun SettingSection(title:String,icon:Int?=null,modifier:Modifier=Modifier,tint:Color?=MygsColors.Muted){
 val z=LocalControls.current.sizes
 Row(modifier.padding(bottom=4.dp,start=2.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
  icon?.let{SettingIcon(it,z.sectionIcon,tint)}
  CText(title,z.section)
 }
}

/** One settings row: label left, control right, one line (docs/design.md section 5). */
@Composable
fun SettingRow(label:String,modifier:Modifier=Modifier,onClick:(()->Unit)?=null,cue:Cue=Cue.NAVIGATE,leading:(@Composable ()->Unit)?=null,ink:Color?=null,value:@Composable RowScope.()->Unit)=RowFrame(modifier,onClick,cue){
 val z=LocalControls.current.sizes
 if(leading!=null){leading();Spacer(Modifier.width(12.dp))}
 CText(label,if(ink==null)z.row else z.row.copy(color=ink),Modifier.weight(1f))
 Spacer(Modifier.width(12.dp))
 value()
}

/** A row's size, fill and focus. */
@Composable
private fun RowFrame(modifier:Modifier,onClick:(()->Unit)?,cue:Cue,content:@Composable RowScope.()->Unit){
 val c=LocalControls.current;val z=c.sizes;val fill=LocalRowFill.current
 c.marquee(modifier){modifier->
  Row(c.focus(modifier.fillMaxWidth().heightIn(min=z.rowHeight),onClick,z.radius,z.rowGrow,cue)
   .clip(RoundedCornerShape(z.radius)).background(fill).padding(horizontal=z.rowPadding),verticalAlignment=Alignment.CenterVertically,content=content)
 }
}

/**
 * Left and Right on a row: [act] gets -1 or 1. The row uses both, so focus never leaves it sideways. They follow the
 * reading direction, as switches, choices and sliders are drawn: in Arabic Left is on, the next choice and more.
 */
@Composable
internal fun Modifier.adjust(act:(Int)->Unit):Modifier {
 val rtl=LocalLayoutDirection.current==LayoutDirection.Rtl
 return onKeyEvent{
  if(it.key!=Key.DirectionLeft&&it.key!=Key.DirectionRight)false
  else {if(it.type==KeyEventType.KeyDown)act(if(towardsEnd(it.key==Key.DirectionRight,rtl))1 else -1);true}
 }
}

/** What a choice row and a panel choice share: [index] is the choice shown, [modifier] goes on the row, [step] takes -1 or 1 and [open] opens the list. */
class ChoiceState(val index:Int,val modifier:Modifier,val step:(Int)->Unit,val open:()->Unit)

/**
 * A choice: Left and Right change the value (the other way round in Arabic) and stop at the ends; A or a tap opens the list of
 * every choice under the row (desktop UI-Choice) when the screen is a [SettingMenuHost]. A value
 * that is not one of [choices] (an older build's, an enum with no default) shows the first, but
 * the list ticks none, so every line can be chosen. With [unlisted] its index is -1: Right goes to the first choice.
 */
@Composable
fun <T> choiceState(choices:List<Choice<T>>,value:T,onChange:(T)->Unit,reselect:Boolean=false,unlisted:Boolean=false):ChoiceState {
 val c=LocalControls.current;val menu=LocalSettingMenu.current
 val found=choices.indexOfFirst{it.value==value};val index=if(unlisted)found else found.coerceAtLeast(0)
 val self=remember{FocusRequester()};val place=remember{arrayOfNulls<LayoutCoordinates>(1)}
 return ChoiceState(index,Modifier.focusRequester(self).onGloballyPositioned{place[0]=it},
  step={d->val next=stepIndex(choices.size,index,d);if(next==null)c.cue(Cue.ERROR) else {c.cue(Cue.NAVIGATE);onChange(choices[next].value)}},
  open={menu?.show(place[0],choices.map{it.label},found,self,reselect){onChange(choices[it].value)}})
}

/** A choice's value: the arrows, dim at an end, around the shown choice's label. */
@Composable
fun <T> ChoiceValue(choices:List<Choice<T>>,index:Int,unlisted:String?=null){
 val z=LocalControls.current.sizes
 Row(verticalAlignment=Alignment.CenterVertically){
  CText("‹",z.row.copy(color=if(index>0)MygsColors.Muted else MygsColors.Line))
  CText(choices.getOrNull(index)?.label?:unlisted.orEmpty(),z.row.copy(fontWeight=FontWeight.SemiBold),Modifier.padding(horizontal=10.dp).widthIn(max=z.choiceMax))
  CText("›",z.row.copy(color=if(index<choices.lastIndex)MygsColors.Muted else MygsColors.Line))
 }
}

/** A settings row for [choiceState]. */
@Composable
/** [reselect]: choosing the shown value applies it again. [unlisted]: the words for a value that is none of [choices]. */
fun <T> ChoiceRow(label:String,choices:List<Choice<T>>,value:T,onChange:(T)->Unit,modifier:Modifier=Modifier,reselect:Boolean=false,unlisted:String?=null){
 val c=choiceState(choices,value,onChange,reselect,unlisted!=null)
 SettingRow(label,modifier.then(c.modifier).adjust(c.step),cue=Cue.CONFIRM,onClick=c.open){ChoiceValue(choices,c.index,unlisted)}
}

/**
 * A slider: Left and Right move along the track, a finger sets the value under it; in Arabic it fills from the right. With marked
 * points ([SliderRange.ticks]) it is the stepped slider: it takes only those values.
 */
@Composable
fun SliderRow(label:String,value:Int,onChange:(Int)->Unit,modifier:Modifier=Modifier,range:SliderRange=SliderRange(),format:(Int)->String={"$it"}){
 val c=LocalControls.current;val z=c.sizes
 val ticks=range.ticks?.takeIf{it.isNotEmpty()}
 // The new value first, so a volume slider answers at its new level.
 fun move(d:Int){val next=range.step(value,d>0);if(next==null)c.cue(Cue.ERROR) else {onChange(next);c.cue(Cue.NAVIGATE)}}
 val now=rememberUpdatedState(value to onChange)
 val rtl=LocalLayoutDirection.current==LayoutDirection.Rtl
 /** [at] from the left and [width] in pixels; [r] is the knob's radius, where the track starts and ends. */
 fun touch(at:Float,width:Int,r:Float){val x=if(rtl)width-at else at;val (v,set)=now.value;val next=range.at((x-r)/(width-2*r).coerceAtLeast(1f));if(next!=v)set(next)}
 RowFrame(modifier.adjust(::move),null,Cue.CONFIRM){
  Layout({
  CText(label,z.row,maxLines=2)
  SliderTrack(range.fraction(value),if(ticks!=null&&ticks.size>1)List(ticks.size){it/(ticks.size-1f)} else emptyList(),Modifier.fillMaxWidth()
   .pointerInput(range,rtl){detectTapGestures{touch(it.x,size.width,6.dp.toPx())}}
   .pointerInput(range,rtl){detectHorizontalDragGestures{e,_->touch(e.position.x,size.width,6.dp.toPx())}})
  CText(format(value),z.row.copy(fontWeight=FontWeight.SemiBold,textAlign=TextAlign.End))
  },Modifier.weight(1f)){(name,track,figure),c->
   // The name comes first: in a narrow row the value's room, then the track, give way to it.
   val room=c.maxWidth-24.dp.roundToPx();val wanted=name.maxIntrinsicWidth(Constraints.Infinity)
   val slot=if(wanted+z.sliderWidth.roundToPx()+z.sliderValue.roundToPx()<=room)z.sliderValue.roundToPx()
    else figure.maxIntrinsicWidth(Constraints.Infinity).coerceIn(48.dp.roundToPx(),z.sliderValue.roundToPx())
   val length=(room-wanted-slot).coerceIn(48.dp.roundToPx(),z.sliderWidth.roundToPx())
   val parts=listOf(name.measure(Constraints(maxWidth=(room-length-slot).coerceAtLeast(0))),track.measure(Constraints.fixedWidth(length)),figure.measure(Constraints.fixedWidth(slot)))
   val height=parts.maxOf{it.height}
   layout(c.maxWidth,height){
    listOf(0,c.maxWidth-slot-12.dp.roundToPx()-length,c.maxWidth-slot).forEachIndexed{i,x->parts[i].placeRelative(x,(height-parts[i].height)/2)}
   }
  }
 }
}

/** A slider's track, filled to [fraction] in the reading direction, with a dot at each of its marked points ([marks], fractions too). */
@Composable
internal fun SliderTrack(fraction:Float,marks:List<Float>,modifier:Modifier){
 val at=animateFloatAsState(fraction,if(LocalControls.current.reduced())snap() else tween(120,easing=Easing),label="slider")
 Canvas(modifier.height(20.dp)){scale(if(layoutDirection==LayoutDirection.Rtl)-1f else 1f,1f){
  val r=6.dp.toPx();val y=size.height/2;val to=size.width-r;val x=r+(to-r)*at.value
  drawLine(MygsColors.Line,Offset(r,y),Offset(to,y),4.dp.toPx(),StrokeCap.Round)
  drawLine(MygsColors.Accent,Offset(r,y),Offset(x,y),4.dp.toPx(),StrokeCap.Round)
  for(m in marks){val mark=r+(to-r)*m;drawCircle(if(mark<=x)MygsColors.OnAccent else MygsColors.Muted,1.dp.toPx(),Offset(mark,y))}
  drawCircle(MygsColors.Foreground,r,Offset(x,y))
 }}
}

/** A switch: A or a tap toggles, Left turns it off, Right turns it on, the other way round in Arabic (desktop UI-Switch). */
@Composable
fun ToggleRow(label:String,checked:Boolean,onChange:(Boolean)->Unit,modifier:Modifier=Modifier){
 val c=LocalControls.current
 fun key(k:RowKey){val next=switchKey(checked,k);if(next==null)c.cue(Cue.ERROR) else {c.cue(Cue.NAVIGATE);onChange(next)}}
 SettingRow(label,modifier.adjust{key(if(it<0)RowKey.LEFT else RowKey.RIGHT)},onClick={onChange(!checked)}){
  SwitchKnob(checked)
 }
}

/** A switch's track and knob, as the desktop's UI-Switch. */
@Composable
fun SwitchKnob(checked:Boolean){
 val z=LocalControls.current.sizes
 Box(Modifier.size(z.switchWidth,z.switchHeight).clip(CircleShape).background(if(checked)SWITCH_ON else SWITCH_OFF),contentAlignment=if(checked)Alignment.CenterEnd else Alignment.CenterStart){
  Box(Modifier.padding(3.dp).size(z.knob).clip(CircleShape).background(SWITCH_KNOB))
 }
}

/** A row that shows a value or opens something: [onClick] adds the chevron (desktop Row and InfoRow). */
@Composable
fun LinkRow(label:String,value:String,modifier:Modifier=Modifier,leading:(@Composable ()->Unit)?=null,ink:Color?=null,onClick:(()->Unit)?=null){
 val z=LocalControls.current.sizes
 SettingRow(label,modifier,onClick,cue=Cue.CONFIRM,leading=leading,ink=ink){
  CText(value,z.row.copy(color=MygsColors.Muted),Modifier.widthIn(max=z.linkMax))
  if(onClick!=null)SettingIcon(R.drawable.ic_chevron_right,16.dp,MygsColors.Muted,Modifier.padding(start=8.dp))
 }
}

/** An emulator's own logo, else the package icon. */
@Composable
fun EmulatorMark(id:String,size:Dp=LocalControls.current.sizes.logo){
 val logo=emulatorLogo(id)
 if(logo!=null)Image(painterResource(logo),null,Modifier.size(size)) else SettingIcon(R.drawable.ic_package,size,MygsColors.Muted)
}

/** A shared row ([RowSpec]) drawn with these controls, with why its last change failed under it. */
@Composable
fun SpecControl(spec:RowSpec,modifier:Modifier=Modifier){
 SpecRow(spec,modifier)
 spec.failed?.let{CText(it,LocalControls.current.sizes.hint,Modifier.padding(start=12.dp),2)}
}

/** A link to an emulator leads with its logo. */
@Suppress("UNCHECKED_CAST")
@Composable
private fun SpecRow(spec:RowSpec,modifier:Modifier)=when(spec){
 is RowSpec.Toggle->ToggleRow(spec.info.title,spec.value,spec.change,modifier)
 is RowSpec.Pick<*>->(spec as RowSpec.Pick<Any?>).let{ChoiceRow(spec.info.title,it.choices,it.value,it.change,modifier,it.reselect,it.unlisted)}
 is RowSpec.Slider->SliderRow(spec.info.title,spec.value,spec.change,modifier,spec.range,spec.format)
 is RowSpec.Link->LinkRow(spec.info.title,spec.value,modifier,leading=spec.emulator?.let{id->{EmulatorMark(id)}},onClick=spec.open)
 is RowSpec.Locked->LockedRow(spec.info.title,spec.line,modifier)
 is RowSpec.Entry->SettingDraftRow(spec.info.title,spec.value,spec.fields.map{(label,text)->SettingDraftField(label,text,androidx.compose.ui.text.input.KeyboardType.Number)},
  clearLabel=spec.clear?.let{"Clear"},onClear={spec.clear?.invoke()},modifier=modifier){draft->spec.save(draft)?.let{(field,why)->SettingDraftError(field,why)}}
}

/** A group's icon: a section's, a host's, or an emulator's logo (null tint keeps its colours). */
fun GroupIcon.res()=when(this){
 is GroupIcon.Section->sectionIcon(id)
 GroupIcon.Host->R.drawable.ic_monitor
 is GroupIcon.Emulator->emulatorLogo(id)?:R.drawable.ic_package
}
fun GroupIcon.isLogo()=this is GroupIcon.Emulator&&emulatorLogo(id)!=null

/** The open list of a choice row. [SettingMenuHost] draws it over its content, in the same window. */
class SettingMenu {
 class Open(val row:LayoutCoordinates,val labels:List<String>,val selected:Int,val back:FocusRequester,val pick:(Int)->Unit,val reselect:Boolean=false){fun chosen(i:Int){if(i!=selected||reselect)pick(i)}}
 var open by mutableStateOf<Open?>(null);private set
 /** The list opens against [row], read where it is now (a page may still be moving); focus returns to [back] when it closes. */
 fun show(row:LayoutCoordinates?,labels:List<String>,selected:Int,back:FocusRequester,reselect:Boolean=false,pick:(Int)->Unit){if(row!=null&&row.isAttached&&labels.isNotEmpty())open=Open(row,labels,selected,back,pick,reselect)}
 /** [focus] false when the screen under it is going away or a finger closed it: nothing takes focus back there. */
 fun close(focus:Boolean=true){val was=open?:return;if(focus)runCatching{was.back.requestFocus()};open=null}
}
val LocalSettingMenu=compositionLocalOf<SettingMenu?>{null}

/** Wraps a screen whose choice rows open their list with A or a tap. Back closes an open list before anything else. [menu] for a screen that reads it from outside. */
@Composable
fun SettingMenuHost(modifier:Modifier=Modifier,menu:SettingMenu=remember{SettingMenu()},content:@Composable ()->Unit){
 val c=LocalControls.current
 val place=remember{arrayOfNulls<LayoutCoordinates>(1)}
 val open=menu.open
 DisposableEffect(open!=null){
  if(open==null)return@DisposableEffect onDispose{}
  val unbind=c.bindBack{menu.close(it)}
  // Closed: the screen's own Back again. Leaving the screen with the list open: that hook is gone with it.
  onDispose{unbind(menu.open!=null)}
 }
 Box(modifier.onGloballyPositioned{place[0]=it}){
  CompositionLocalProvider(LocalSettingMenu provides menu,content=content)
  val host=place[0]
  if(open!=null&&host!=null&&host.isAttached&&open.row.isAttached)MenuList(menu,open,host.localBoundingBoxOf(open.row,false),host.size)
 }
}

private val MENU_PAD=6.dp

/**
 * The list: one focus target that holds the keys, so focus cannot wander to the rows behind.
 * Up and Down move the highlight, A chooses, Left and Right do nothing; a tap chooses a line and
 * a tap beside the list closes it. A solid fill marks the highlighted line and a tick the
 * current value, as on the desktop.
 */
@Composable
private fun MenuList(menu:SettingMenu,open:SettingMenu.Open,row:Rect,host:IntSize){
 val c=LocalControls.current;val z=c.sizes;val density=LocalDensity.current
 var at by remember(open){mutableStateOf(open.selected.coerceIn(0,open.labels.lastIndex))}
 val focus=remember{FocusRequester()};val scroll=rememberScrollState()
 val item=with(density){z.menuItem.roundToPx()};val pad=with(density){MENU_PAD.roundToPx()}
 val height=minOf(open.labels.size*item+2*pad,maxOf(item+2*pad,host.height-2*pad))
 val top=menuTop(row.top.toInt(),row.bottom.toInt(),height,host.height,pad)
 LaunchedEffect(open){withFrameNanos{};runCatching{focus.requestFocus()}}
 // The least scroll that shows the highlighted line.
 LaunchedEffect(at,height){scroll.scrollTo(scroll.value+MinimalScroll(0f).calculateScrollDistance((at*item-scroll.value).toFloat(),item.toFloat(),(height-2*pad).toFloat()).toInt())}
 Box(Modifier.fillMaxSize().background(MygsColors.Background.copy(alpha=LIST_DIM)).tap(Cue.BACK){menu.close(false)}){
  Column(Modifier.align(AbsoluteAlignment.TopLeft).absoluteOffset{IntOffset(row.left.toInt(),top)}.width(with(density){row.width.toDp()}).height(with(density){height.toDp()})
   .clip(RoundedCornerShape(z.cardRadius)).background(MygsColors.Surface).border(LIST_EDGE,LIST_EDGE_INK,RoundedCornerShape(z.cardRadius))
   .pointerInput(open){detectTapGestures{}}
   .focusRequester(focus).onKeyEvent{e->
    val down=e.type==KeyEventType.KeyDown
    when(e.key){
     Key.DirectionUp,Key.DirectionDown->{if(down)stepIndex(open.labels.size,at,if(e.key==Key.DirectionUp)-1 else 1)?.let{at=it;c.cue(Cue.NAVIGATE)};true}
     Key.DirectionLeft,Key.DirectionRight->true
     Key.ButtonA,Key.DirectionCenter,Key.Enter,Key.NumPadEnter->{if(!down){c.cue(Cue.CONFIRM);menu.close();open.chosen(at)};true}
     else->false
    }
   }.focusable().padding(MENU_PAD).verticalScroll(scroll)){
   open.labels.forEachIndexed{i,label->
    Row(Modifier.fillMaxWidth().height(z.menuItem).clip(RoundedCornerShape(z.radius)).background(if(i==at)MygsColors.Accent.copy(alpha=ROW_TINT) else Color.Transparent)
     .tap{menu.close(false);open.chosen(i)}
     .padding(horizontal=12.dp),verticalAlignment=Alignment.CenterVertically){
     CText(label,z.row.copy(fontWeight=if(i==open.selected)FontWeight.SemiBold else FontWeight.Normal),Modifier.weight(1f))
     if(i==open.selected)SettingIcon(R.drawable.ic_check,16.dp,MygsColors.Foreground)
    }
   }
  }
 }
}

/**
 * How lists and grids follow focus: they scroll only when the focused item is not fully on
 * screen, by the least distance that shows it with [margin] to spare for its zoom and ring.
 * The Android TV default keeps the focused item at a fixed point and measures it with its zoom,
 * so the grid moves up and down while one tile grows and another shrinks.
 */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
class MinimalScroll(private val margin:Float):androidx.compose.foundation.gestures.BringIntoViewSpec {
 override fun calculateScrollDistance(offset:Float,size:Float,containerSize:Float):Float {
  val start=offset-margin;val end=offset+size+margin
  return when {
   start>=0f&&end<=containerSize->0f
   start<0f||end-start>containerSize->start
   else->end-containerSize
  }
 }
}

/**
 * One Settings category, as a card (icon, name, [summary], chevron) and as a rail entry (icon,
 * name). [open] runs from 0, the card, to 1, the rail; it is read while laying out and drawing
 * only. The screen decides whether it takes focus; A or a tap runs [onClick] with [cue].
 */
@Composable
fun RailItem(icon:Int,label:String,summary:String,home:Boolean,selected:Boolean,open:State<Float>,modifier:Modifier,cue:Cue=Cue.CONFIRM,onClick:()->Unit){
 val c=LocalControls.current;val z=c.sizes
 val ink=if(home||selected)MygsColors.Foreground else MygsColors.Muted
 Row(c.focus(modifier
  .layout{m,k->val h=lerp(z.homeItem.roundToPx(),z.railItem.roundToPx(),open.value);val p=m.measure(k.copy(minHeight=h,maxHeight=h));layout(p.width,h){p.place(0,0)}},
  onClick,z.radius,0.03f,cue)
  .drawBehind{
   val t=open.value;val r=CornerRadius(z.radius.toPx())
   if(t<1f){drawRoundRect(MygsColors.Surface,alpha=1f-t,cornerRadius=r);drawRoundRect(MygsColors.Line,alpha=1f-t,cornerRadius=r,style=Stroke(1.dp.toPx()))}
   if(selected)drawRoundRect(MygsColors.AccentSoft,alpha=t,cornerRadius=r)
  }
  .padding(horizontal=14.dp),verticalAlignment=Alignment.CenterVertically){
  SettingIcon(icon,24.dp,if(home)MygsColors.Muted else ink,Modifier.graphicsLayer{val s=1f-0.2f*open.value;scaleX=s;scaleY=s})
  Spacer(Modifier.width(14.dp))
  Box(Modifier.weight(1f).fillMaxHeight()){
   // The name sits above the card's line and settles in the middle as the line fades.
   CText(label,z.section.copy(color=ink),Modifier.align(Alignment.CenterStart).graphicsLayer{
    val t=open.value;val s=1f-0.125f*t;scaleX=s;scaleY=s;transformOrigin=TransformOrigin(0f,0.5f);translationY=-9.dp.toPx()*(1f-t)
   })
   CText(summary,z.caption,Modifier.align(Alignment.CenterStart).padding(end=28.dp).graphicsLayer{alpha=1f-open.value;translationY=11.dp.toPx()})
   SettingIcon(R.drawable.ic_chevron_right,18.dp,MygsColors.Muted,Modifier.align(Alignment.CenterEnd).graphicsLayer{alpha=1f-open.value})
  }
 }
}

/** The information column: a row's name, what it does, a [note] and its facts (when a change takes effect among them). No background. */
@Composable
fun InfoPane(info:SettingInfo,note:String?,modifier:Modifier){
 val z=LocalControls.current.sizes
 Column(modifier.padding(top=8.dp),verticalArrangement=Arrangement.spacedBy(12.dp)){
  CText(info.title,z.infoTitle,maxLines=2)
  if(info.text.isNotEmpty())CText(info.text,z.infoText,maxLines=9)
  if(note!=null)CText(note,z.caption.copy(color=MygsColors.Foreground),maxLines=2)
  if(info.facts.isNotEmpty())Column{
   info.facts.forEach{(name,value)->
    Box(Modifier.fillMaxWidth().height(1.dp).background(MygsColors.Line.copy(alpha=0.6f)))
    Row(Modifier.fillMaxWidth().padding(vertical=9.dp),horizontalArrangement=Arrangement.spacedBy(10.dp)){
     CText(name,z.caption,Modifier.weight(1f))
     CText(value,z.caption.copy(color=MygsColors.Foreground,fontWeight=FontWeight.SemiBold,textAlign=TextAlign.End),Modifier.weight(1.4f),maxLines=3)
    }
   }
  }
 }
}
