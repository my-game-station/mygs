package app.mygs.phone

import android.os.SystemClock
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import app.mygs.ui.BasicText
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.text.style.TextOverflow
import app.mygs.ui.MygsColors
import app.mygs.ui.ControlSizes
import app.mygs.ui.Controls
import app.mygs.ui.Cue
import app.mygs.ui.cornerPx
import app.mygs.ui.liftGlow
import app.mygs.ui.liftShadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.graphics.BlendMode

/** The phone's sizes (docs/design.md sections 8 and 13): a landscape screen about 360 dp tall. Colours are [MygsColors]. */
object Phone {
 /** Panels, sheets, windows, menus and cards. */
 val CardRadius=10.dp
 /** Buttons, rows, fields and tabs. */
 val ControlRadius=8.dp
 val RowHeight=44.dp
 val TopBarHeight=34.dp
 /** The upright pages' head: the name and the tools. */
 val HeadHeight=52.dp
 val CoverWidth=72.dp
 /** Screen edges beside the notch-safe inset. */
 val EdgeX=12.dp
 val PanelHandleWidth=13.6.dp
 val PanelHandleHeight=64.dp
 val PanelHandleDotRadius=1.5.dp
 val PanelHandleDotSpacing=7.dp

 // Type roles: 28 an upright page's name, 20 selected item, 16 screen title, 14 row, 12 caption, 11 hint.
 val PageTitle=TextStyle(fontSize=28.sp,fontWeight=FontWeight.Bold,color=MygsColors.Foreground)
 val ItemTitle=TextStyle(fontSize=20.sp,fontWeight=FontWeight.SemiBold,color=MygsColors.Foreground)
 val ScreenTitle=TextStyle(fontSize=16.sp,fontWeight=FontWeight.SemiBold,color=MygsColors.Foreground)
 val Row=TextStyle(fontSize=14.sp,color=MygsColors.Foreground)
 val Caption=TextStyle(fontSize=12.sp,color=MygsColors.Muted)
 val Hint=TextStyle(fontSize=11.sp,color=MygsColors.Muted)
}

/** Motion tokens (docs/design.md section 9): one easing, three durations. */
object Motion {
 val Easing=CubicBezierEasing(0.22f,0.8f,0.24f,1f)
 const val MICRO=120
 const val PEER=220
 const val DRILL=260
 fun <T> micro():FiniteAnimationSpec<T> = tween(MICRO,easing=Easing)
 fun <T> peer():FiniteAnimationSpec<T> = tween(PEER,easing=Easing)
 fun <T> drill():FiniteAnimationSpec<T> = tween(DRILL,easing=Easing)
}

/**
 * How a focused item looks, as in the launcher: never a ring.
 * - [FLAT]: a row or button is washed in the accent.
 * - [LIFT]: a cover or card floats on a soft shadow in a light halo, with a sheen over its top.
 * - [GLOW]: a button filled with a colour (Play) keeps it and stands in the same halo; a tint on it is easy to miss.
 * - [FILL]: a window's button draws its own fill ([AnswerButton]).
 */
enum class PhoneLook{FLAT,LIFT,GLOW,FILL}
/** The accent's part of a [PhoneLook.FLAT] item: the launcher's 0.3 leaves muted text on a raised row under 4.5:1. */
internal const val FLAT_TINT=0.25f

/**
 * The focus look: the focused item grows and takes its [look], drawn in the draw phase only so a focus move recomposes nothing.
 * [active] marks the game the Shelf shows: the full look while touch drives the screen, half of it
 * without growth while a controller's focus is elsewhere, so only one item ever looks focused.
 * A tap or A on a controller activates it with [cue].
 */
@Composable
fun Modifier.phoneFocus(onClick:(()->Unit)?=null,radius:Dp=Phone.ControlRadius,grow:Float=0.04f,cue:Cue=Cue.CONFIRM,active:Boolean=false,look:PhoneLook=PhoneLook.FLAT):Modifier {
 val app=LocalPhone.current
 var focused by remember{mutableStateOf(false)}
 // Set by this item's own A KeyDown: an A KeyUp from a press that began elsewhere does not click.
 var pressed by remember{mutableStateOf(false)}
 val reduced=app.settings.reducedMotion
 val full=focused||active&&LocalInputModeManager.current.inputMode==InputMode.Touch
 val spec:FiniteAnimationSpec<Float> =if(reduced)Motion.micro() else Motion.peer()
 val p=animateFloatAsState(if(full)1f else if(active)0.5f else 0f,spec,label="focus")
 val g=animateFloatAsState(if(full)1f else 0f,spec,label="grow")
 val interaction=remember{MutableInteractionSource()}
 val growBy=if(reduced)0f else grow
 // Above its neighbours while shown, so the grown item and its halo are never covered.
 var m=this.zIndex(if(focused||active)1f else 0f).graphicsLayer{val s=1f+growBy*g.value;scaleX=s;scaleY=s}
 // The halo first, then a card's shadow over its lower half: lit around, dark below.
 if(look==PhoneLook.LIFT||look==PhoneLook.GLOW)m=m.liftGlow(radius){p.value}
 if(look==PhoneLook.LIFT)m=m.liftShadow(radius,narrow=true){p.value}
 // Screened, so white text stays white.
 if(look==PhoneLook.FLAT)m=m.drawWithContent{
  drawContent()
  val r=radius.cornerPx(this,size)
  if(p.value>0f)drawRoundRect(MygsColors.Accent,alpha=FLAT_TINT*p.value,cornerRadius=CornerRadius(r,r),blendMode=BlendMode.Screen)
 }
 m=m.onFocusChanged{
  if(it.isFocused&&!focused&&SystemClock.uptimeMillis()-app.lastMoveAt<250)app.cue(Cue.NAVIGATE)
  focused=it.isFocused
  if(!it.isFocused)pressed=false
 }
 if(onClick==null)return m.focusable(interactionSource=interaction)
 m=m.onKeyEvent{
  // Consume both halves of A: an unhandled A would also arrive as the centre key and click twice.
  if(it.key!=Key.ButtonA)false else {
   when(it.type){
    KeyEventType.KeyDown->pressed=true
    KeyEventType.KeyUp->if(pressed){pressed=false;app.cue(cue);onClick()}
   }
   true
  }
 }.clickable(interactionSource=interaction,indication=null){app.cue(cue);onClick()}
 return m
}

/** The setting controls' sizes on a phone: the TV's controls on 44 dp rows. */
val PhoneControls=ControlSizes(rowHeight=Phone.RowHeight,rowPadding=12.dp,rowGrow=0.02f,radius=Phone.ControlRadius,cardRadius=Phone.CardRadius,
 row=Phone.Row,section=Phone.ScreenTitle,infoTitle=Phone.ScreenTitle,infoText=Phone.Caption.copy(lineHeight=17.sp),caption=Phone.Caption,hint=Phone.Hint,
 sectionIcon=16.dp,choiceMax=150.dp,linkMax=180.dp,sliderWidth=120.dp,sliderValue=64.dp,switchWidth=36.dp,switchHeight=20.dp,knob=14.dp,
 menuItem=40.dp,logo=22.dp,homeItem=Phone.RowHeight,railItem=40.dp)

/** The shared setting controls with the phone's sizes and focus look; an open list closes with Back through [PhoneNav.menuClose]. */
@Composable
fun phoneControls(app:PhoneApp):Controls {
 val modes=LocalInputModeManager.current
 return remember(app,modes){
  val nav=app.nav
  Controls(PhoneControls,{app.cue(it)},{app.settings.reducedMotion},{m,onClick,radius,grow,cue->m.phoneFocus(onClick,radius,grow,cue)},{m,content->content(m)},
   {t,style,m,lines->BasicText(t,m,style=style,maxLines=lines,overflow=TextOverflow.Ellipsis)},
   {close->val mine:(Boolean)->Unit={focus->close(focus&&modes.inputMode==InputMode.Keyboard)};nav.menuClose=mine
    {_->if(nav.menuClose===mine)nav.menuClose=null}},device="phone")
 }
}
