package app.mygs.receiver.tv

import android.os.SystemClock
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.foundation.interaction.HoverInteraction
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Color
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import androidx.compose.ui.layout.layout
import androidx.compose.ui.relocation.bringIntoView as askToShow
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.isSpecified
import app.mygs.core.settings.*
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig

/** What every TV composable shares: cues, motion preference and the UI thread. */
class TvUi(val sounds:Sounds,val settings:ClientSettings,val post:(()->Unit)->Unit) {
 /** When a direction key last went down (uptime ms): focus that follows it plays a cue. */
 @Volatile var lastMoveAt=0L
 /** The press at [lastMoveAt] once it has given its navigate cue. */
 @Volatile private var cuedAt=0L
 /** True while direction presses come faster than [FAST_MOVE_MS] (a held key's repeats): [tvFocus] drops the lift at once. Stale once the presses stop, so a later focus change in code animates. */
 val fastMove get()=fast&&isFastMove(SystemClock.uptimeMillis()-lastMoveAt)
 @Volatile private var fast=false
 /** Counts direction presses: a hover highlight clears on the next one ([tvFocus]). */
 var keys by androidx.compose.runtime.mutableIntStateOf(0);private set
 fun moved(){val now=SystemClock.uptimeMillis();fast=isFastMove(now-lastMoveAt);lastMoveAt=now;keys++;directionHeld=true}
 /** A direction key is down now, and how many have been let go: a row's first item tells a held Left from a new one ([ToolsGate]). */
 var directionHeld=false;private set
 var directionUps=0;private set
 fun released(){directionHeld=false;directionUps++}
 /** The window lost focus or paused mid-hold: its key up never comes, so the held key counts as let go. */
 fun keysLost(){if(directionHeld)released()}
 /** The navigate cue for the last direction press, once: focus passing through several items for it, or moved in code for it, clicks no more. */
 fun cueMove(){val at=lastMoveAt;if(at!=0L&&cuedAt!=at){cuedAt=at;cue(Cue.NAVIGATE)}}
 fun cue(c:Cue)=sounds.play(c)
 val reduced get()=settings.reducedMotion
 /** The controller glyph family in use, null for a remote, keyboard, mouse or touch ([PadHint]). */
 var padFamily by androidx.compose.runtime.mutableStateOf<String?>(null)
 fun inputFrom(family:String?){if(padFamily!=family)padFamily=family}
}
val LocalTvUi=staticCompositionLocalOf<TvUi>{error("TvUi not provided")}

/** Presses closer than this are a held key's repeats (Android repeats about every 50 ms) or a fast drum on the remote. */
const val FAST_MOVE_MS=150L
fun isFastMove(sincePrevious:Long)=sincePrevious in 0 until FAST_MOVE_MS

/**
 * How a focused item shows focus in MyGS Launcher. MyGS TV ignores it and keeps its ring and
 * tint with the caller's grow ([PLAIN] aside).
 * - [TILE], [COVER], [SMALL]: a card lifts to one absolute [scale], whatever grow the caller passes, over a big soft
 *   deep soft shadow, a halo in its own colour and a sheen across its top: it flies (after tvOS).
 * - [ROW]: a row, menu option or button gets a flat accent tint and at most a [ROW_GROW_MAX] scale, no shadow.
 * - [FILL]: a window's button, which draws its own strong fill as focus comes ([WindowButton]); it only scales, as a row.
 * - [PLAIN]: the top bar's tabs and tools only scale (1 + grow x 1.6); their text and icon carry the look ([TextLift]).
 * - [AUTO]: [TILE] for an item at [Tv.CardRadius] or [ArtCorner], else [ROW].
 */
enum class FocusLook(val scale:Float,val shadow:Boolean){
 AUTO(1f,false),TILE(1.2f,true),COVER(1.24f,true),SMALL(1.12f,true),ROW(1f,false),FILL(1f,false),PLAIN(1f,false);
}
/** The most a [FocusLook.ROW] item grows: wide rows barely scale. */
const val ROW_GROW_MAX=0.04f
/** The top bar's grow factor over the caller's grow ([FocusLook.PLAIN]). */
internal const val PLAIN_GROW=1.6f

/** The look an item gets: [plain] is the older flag for [FocusLook.PLAIN]; [FocusLook.AUTO] picks by [cardRadius]. */
fun resolveLook(kind:FocusLook,plain:Boolean,cardRadius:Boolean)=when{
 plain->FocusLook.PLAIN
 kind!=FocusLook.AUTO->kind
 cardRadius->FocusLook.TILE
 else->FocusLook.ROW
}
/** The focused scale: MyGS TV grows by [grow]; MyGS Launcher lifts each [kind] to its own size ([launcher] true). */
fun focusScale(kind:FocusLook,grow:Float,launcher:Boolean):Float=when{
 kind==FocusLook.PLAIN->1f+grow*PLAIN_GROW
 !launcher->1f+grow
 kind.shadow->kind.scale
 else->1f+grow.coerceAtMost(ROW_GROW_MAX)
}

/** An item's focus progress, 0 to 1, for [tvFocus]'s `progress`: read it only in draw or layout lambdas ([followLift]). */
@Composable
fun rememberFocusProgress()=remember{Animatable(0f)}

/**
 * Keeps a label under a lifted tile a fixed distance below the tile's grown bottom edge: [tileHeight] is the tile's
 * height and [kind] its look. Read in the draw phase only.
 */
fun Modifier.followLift(progress:Animatable<Float,AnimationVector1D>,kind:FocusLook,tileHeight:Dp)=
 if(!BuildConfig.LAUNCHER)this else graphicsLayer{translationY=(kind.scale-1f)*tileHeight.toPx()/2f*progress.value}

/** What a focused item remembers without composing: not state, so a focus move or hover redraws and recomposes nothing. */
private class FocusFlags{var focused=false;var hovered=false;var pressed=false;var look=true}

/**
 * The MyGS focus look on TV. MyGS TV: the focused item grows by [grow], gets a ring just outside
 * its edge and is tinted. MyGS Launcher: the look of [kind] ([FocusLook]). Focus is read in the draw and layout phases
 * only, so a focus move redraws two items and recomposes none. Focusing runs faster than unfocusing.
 * A, Enter and the remote's centre key activate with the confirm cue.
 *
 * @param kind MyGS Launcher's look: [FocusLook.TILE], [FocusLook.COVER] or [FocusLook.SMALL] for cards, [FocusLook.ROW]
 *  for rows, menu options and buttons, [FocusLook.PLAIN] for the top bar; [FocusLook.AUTO] picks by [radius].
 * @param progress the item's focus progress from [rememberFocusProgress], to move a label ([followLift]) or recolour a
 *  fill in step with the look; null keeps it private.
 */
@Composable
fun Modifier.tvFocus(
 onClick:(()->Unit)?=null,
 radius:Dp=Tv.CardRadius,
 grow:Float=0.06f,
 ring:Boolean=true,
 onFocused:(()->Unit)?=null,
 cue:Cue=Cue.CONFIRM,
 /** False holds the focus look off (its grow and ring animate in once it is true again). */
 look:Boolean=true,
 /** A long press with touch or the mouse (the menu Y or Menu opens from the remote). */
 onLongClick:(()->Unit)?=null,
 /** The same as kind = [FocusLook.PLAIN]. */
 plain:Boolean=false,
 kind:FocusLook=FocusLook.AUTO,
 progress:Animatable<Float,AnimationVector1D>?=null,
 /** MyGS Launcher: the halo's colour for a card ([glowInk] of its picture); null is soft white. */
 glow:Color?=null,
 /** Holds the real item's current lift while its Home menu owns focus. */
 holdLook:(()->Boolean)?=null,
):Modifier {
 val ui=LocalTvUi.current
 val launcher=BuildConfig.LAUNCHER
 val k=resolveLook(kind,plain,radius==Tv.CardRadius||!radius.isSpecified)
 val scale=if(ui.reduced)1f else focusScale(k,grow,launcher)
 val p=progress?:rememberFocusProgress()
 val flags=remember{FocusFlags()}
 val z=remember{mutableFloatStateOf(0f)}
 val scope=rememberCoroutineScope()
 val interaction=remember{MutableInteractionSource()}
 // Animates toward what the flags say now: in at FOCUS, out at PEER (tvOS: focusing runs faster than unfocusing). While
 // a key repeats, the item losing focus drops at once, so only the newest lift animates and nothing queues behind it.
 val hold=androidx.compose.runtime.rememberUpdatedState(holdLook)
 val retarget=remember(p){retarget@{
  if(hold.value?.invoke()==true)return@retarget
  val on=(flags.focused||flags.hovered)&&flags.look
  if(on)z.floatValue=1f else if(z.floatValue>0f)z.floatValue=0.5f
  scope.launch{
   if(!on&&launcher&&ui.fastMove)p.snapTo(0f)
   else p.animateTo(if(on)1f else 0f,if(ui.reduced)Motion.micro() else if(on)Motion.focus() else Motion.peer())
   if(!on&&!flags.focused&&!flags.hovered)z.floatValue=0f
  }
  Unit
 }}
 flags.look=look
 LaunchedEffect(look){retarget()}
 if(holdLook!=null)LaunchedEffect(p){
  snapshotFlow{hold.value?.invoke()==true}.collect{held->
   if(held)p.stop() else retarget()
  }
 }
 // MyGS Launcher: the mouse highlights what it is over with the same look until a direction key is used (a mouse never
 // moves the remote's focus, and a stale hover would leave two items looking focused).
 if(launcher)LaunchedEffect(interaction){
  var clear:kotlinx.coroutines.Job?=null
  interaction.interactions.collect{i->
   when(i){
    is HoverInteraction.Enter->{
     flags.hovered=true;retarget()
     val at=ui.keys
     clear?.cancel();clear=launch{snapshotFlow{ui.keys}.first{it!=at};flags.hovered=false;retarget()}
    }
    is HoverInteraction.Exit->{clear?.cancel();flags.hovered=false;retarget()}
   }
  }
 }
 // Above its neighbours while focused or settling, so the grown item and its shadow are never covered: placed, not composed.
 // MyGS Launcher: a row is asked to show the item's resting box, outside its scale ([RestBox]).
 var m=(if(launcher&&scale>1f)this.then(RestBox) else this).layout{mm,c->val pl=mm.measure(c);layout(pl.width,pl.height){pl.place(0,0,z.floatValue)}}
  .graphicsLayer{val s=1f+(scale-1f)*p.value;scaleX=s;scaleY=s}
 // The halo first, then the shadow over its lower half: lit around, dark below, the card flying between.
 val effects=LocalStartEffects.current
 if(launcher&&k.shadow)m=m.liftGlow(radius,glow?.toArgb()?:GLOW_INK,effects){p.value}
  .liftShadow(radius,narrow=true,strength=effects){p.value}
 m=m.drawWithContent{
   drawContent()
   val v=p.value
   if(v<=0f)return@drawWithContent
   if(!launcher){if(k!=FocusLook.PLAIN)focusLook(radius,v,v,Tv.Accent,Tv.Foreground,ring)}
   // A flat accent wash, screened so white text stays white: no shadow, no sheen.
   else if(k==FocusLook.ROW)drawRoundRect(Tv.Accent,alpha=ROW_TINT*v*effects(),cornerRadius=CornerRadius(radius.cornerPx(this,size)),blendMode=BlendMode.Screen)
  }
  .onFocusChanged{
   val now=it.isFocused
   if(now&&!flags.focused){
    if(SystemClock.uptimeMillis()-ui.lastMoveAt<250)ui.cueMove()
    onFocused?.invoke()
   }
   if(now!=flags.focused){flags.focused=now;retarget()}
   if(!now)flags.pressed=false
  }
 m=if(onClick!=null){
  m.onKeyEvent{
   // Consume both halves of A: an unhandled A would also arrive as the centre key and click twice.
   if(it.key!=Key.ButtonA)false else {
    when(it.type){
     KeyEventType.KeyDown->flags.pressed=true
     KeyEventType.KeyUp->if(flags.pressed){flags.pressed=false;ui.cue(cue);onClick()}
    }
    true
   }
  }.let{k2->if(onLongClick==null)k2.clickable(interactionSource=interaction,indication=null){ui.cue(cue);onClick()}
   else k2.combinedClickable(interactionSource=interaction,indication=null,onLongClick={ui.cue(Cue.CONFIRM);onLongClick()}){ui.cue(cue);onClick()}}
 } else m.focusable(interactionSource=interaction)
 return m
}

/**
 * Inside a scaled layer, Compose (1.12) reports a focused item's box to its row as its scaled corner with its resting
 * size, so where the row's slot puts it depends on how far it had lifted when asked. This node, outside the scale, asks
 * for its own resting box instead: the item lands the same grown, growing or ungrown.
 */
private object RestBox:androidx.compose.ui.node.ModifierNodeElement<RestBoxNode>(){
 override fun create()=RestBoxNode()
 override fun update(node:RestBoxNode){}
 override fun hashCode()=0x7e57b0
 override fun equals(other:Any?)=other===this
}
private class RestBoxNode:Modifier.Node(),androidx.compose.ui.relocation.BringIntoViewModifierNode{
 override suspend fun bringIntoView(childCoordinates:androidx.compose.ui.layout.LayoutCoordinates,boundsProvider:()->androidx.compose.ui.geometry.Rect?)=askToShow()
}

/** The shared setting controls with the TV's sizes, focus look and Back: an open list takes B first. */
fun tvControls(ui:TvUi,nav:TvNav)=Controls(TvControls,{ui.cue(it)},{ui.reduced},{m,onClick,radius,grow,cue->m.tvFocus(onClick,radius=radius,grow=grow,cue=cue,kind=FocusLook.ROW)},
 {m,content->MarqueeRow(m,content)},{t,style,m,lines->Txt(t,style,m,lines)},
 {close->val before=nav.onBack;val route=nav.top;val mine={menuBack(nav.top==route){close(true)}};nav.onBack=mine
  {open->if(nav.onBack===mine)nav.onBack=if(open)null else before}},device="TV")

/** MyGS Launcher: the soft shadow under a lifted text, so it floats without a pill: the top bar's own BAR_SHADOW. */
val TextLift=BAR_SHADOW

/**
 * MyGS Launcher: lays a row out [edge] wider on each side than its slot, so its items run on to the screen's edges past
 * the side margins; the row's own padding keeps its first item where it was.
 */
fun Modifier.toScreenEdges(edge:androidx.compose.ui.unit.Dp)=layout{m,c->
 val e=edge.roundToPx()
 if(e==0||!c.hasBoundedWidth)return@layout m.measure(c).let{p->layout(p.width,p.height){p.place(0,0)}}
 val p=m.measure(c.copy(minWidth=c.minWidth+2*e,maxWidth=c.maxWidth+2*e))
 layout(p.width-2*e,p.height){p.place(-e,0)}
}
/**
 * MyGS Launcher: lays a scrolling row out [above] and [below] taller than it reports, its content padded by as much, so
 * the row's own clip falls past its lifted cards' halo and shadow ([LIFT_ROOM_ABOVE], [LIFT_ROOM_BELOW]) and they fade out
 * softly. Its place and the room it takes in its column are unchanged.
 */
fun Modifier.liftRoom(above:Dp,below:Dp)=layout{m,c->
 val t=above.roundToPx();val b=below.roundToPx()
 val p=m.measure(c.copy(minHeight=c.minHeight+t+b,maxHeight=if(c.hasBoundedHeight)c.maxHeight+t+b else c.maxHeight))
 layout(p.width,(p.height-t-b).coerceAtLeast(0)){p.place(0,-t)}
}
/** The room the launcher's rows take past the side margins: the safe margin, in MyGS Launcher only. */
val ROW_BLEED get()=if(BuildConfig.LAUNCHER)Tv.SafeX else 0.dp
