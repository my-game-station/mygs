package app.mygs.receiver.tv

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.layout.layout
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import app.mygs.ui.R
import app.mygs.ui.Cue

/** MyGS Launcher: the bar's ink for what is neither active nor focused: white a little dimmed, always over [BAR_SHADOW]. */
internal val BarInk=Tv.Foreground.copy(alpha=0.7f)

/**
 * The launcher bar's right side: the tools (Search, Notifications, Settings, Wi-Fi), then the clock after a thin line, ending on the content's end margin. Tools are icons and labels with
 * no pill or outline.
 */
@Composable
fun LauncherTools(app:TvApp,active:Tab){
 val inSettings=active==Tab.SETTINGS
 // Settings opened from the gear gives focus back to the gear when it closes.
 val gear=androidx.compose.runtime.remember{FocusRequester()}
 val fromGear=androidx.compose.runtime.remember{booleanArrayOf(false)}
 androidx.compose.runtime.LaunchedEffect(inSettings){if(!inSettings&&fromGear[0]){fromGear[0]=false;runCatching{gear.requestFocus()}}}
 Row(Modifier.padding(end=Tv.ContentStart-Tv.SafeX),horizontalArrangement=Arrangement.spacedBy(BAR_TOOL_GAP),verticalAlignment=Alignment.CenterVertically){
  Box{
   BarTool(app,modifier=Modifier.onGloballyPositioned{app.nav.barSearch=it.boundsInRoot()},onClick={app.nav.openBarSearch()}){lit,lift->
    Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
     BarIcon(R.drawable.ic_search,18.dp,lit,lift)
     StartupText("Search",Tv.Row.copy(color=if(lit)Tv.Foreground else BarInk),BAR_SHADOW)
    }
   }
  }
  BellTool(app)
  Box{
   BarTool(app,modifier=Modifier.focusRequester(gear),onClick={if(!inSettings){fromGear[0]=true;app.ui.cue(Cue.PAGE);app.nav.home(Tab.SETTINGS)}}){lit,lift->
    Box(Modifier.barHalo(lift)){GlyphIcon(Glyph.SETTINGS,18.dp,if(inSettings)Tv.Accent else if(lit)Tv.Foreground else BarInk)}
   }
  }
  // Wi-Fi shows the link and opens Android's Wi-Fi settings.
  val context=androidx.compose.ui.platform.LocalContext.current
  val link=rememberNetLink()
  // The confirm sound only when a settings page opened; a TV with none of them gets the error sound, not a silent no-op.
  BarTool(app,onClick={app.ui.cue(if(openWifiSettings(context)!=null)Cue.CONFIRM else Cue.ERROR)}){lit,lift->NetIcon(link,lit,lift)}
  // The clock is status, not a tool: set apart by a thin line, never focused.
  Box(Modifier.padding(end=TOOL_PAD).width(1.dp).height(20.dp).background(BarInk.copy(alpha=0.35f)))
  Clock(app.ui.settings.launcher.showDate)
 }
}
/**
 * Notifications, in both flavors' bars: a dot on the bell while something arrived since it was last opened, in the most
 * urgent one's colour; Select opens it too.
 */
@Composable
internal fun BellTool(app:TvApp){
 val asks=app.asks;val seenAt=app.ui.settings.launcher.noticesSeenAt
 val unread=unreadLevel(LocalNotices.current,asks.open.map{it.ask.created}+listOfNotNull(app.joinSince.takeIf{asks.join!=null}),seenAt)
 Box{
  BarTool(app,modifier=Modifier.focusRequester(app.nav.bell).onGloballyPositioned{app.nav.noticesFrom=it.boundsInRoot()},onClick={app.ui.cue(Cue.CONFIRM);app.nav.noticesOpen=true}){lit,lift->BarIcon(R.drawable.ic_bell_ring,18.dp,lit||unread!=null,lift)}
  if(unread!=null)Dot(levelColor(unread),Modifier.align(Alignment.TopEnd).padding(top=2.dp,end=2.dp))
 }
}
/** The room between bar tools; each tool adds its own [TOOL_PAD] at the sides, the line after the gear as much on its far side. */
internal val BAR_TOOL_GAP=10.dp
private val TOOL_PAD=6.dp

/**
 * A bar tool: focus scales it up, whitens its icon and text and fades in a soft light plate with a soft shadow
 * under it, as tvOS lifts its top bar items. [content] gets the focus progress ([lift], read in
 * draw only) to fade its dark halo out over the plate.
 */
@Composable
private fun BarTool(app:TvApp,modifier:Modifier=Modifier,onClick:()->Unit,content:@Composable (lit:Boolean,lift:()->Float)->Unit){
 var lit by androidx.compose.runtime.remember{androidx.compose.runtime.mutableStateOf(false)}
 val me=androidx.compose.runtime.remember{FocusRequester()}
 val p=rememberFocusProgress()
 val effects=LocalStartEffects.current
 val lift=androidx.compose.runtime.remember(p,effects){{p.value*effects()}}
 Box(modifier.focusRequester(me).onFocusChanged{lit=it.isFocused;if(it.isFocused){app.nav.inTabs=true;app.nav.lastFocused=me}}
  .tvFocus(onClick,radius=Tv.ControlRadius,grow=TOOL_GROW,plain=true,progress=p).toolPlate(lift)
  .height(30.dp).padding(horizontal=TOOL_PAD),contentAlignment=Alignment.CenterStart){content(lit,lift)}
}
/** The bar tool's grow under [FocusLook.PLAIN]: about 1.19x, clearly bigger than its neighbours. */
private const val TOOL_GROW=0.12f
/**
 * The focused tool's plate: white this faint, the tool's own size, its shadow this soft and this low.
 */
internal const val PLATE_ALPHA=0.18f
internal val PLATE_BLUR=10.dp
internal val PLATE_DROP=3.dp
/** The plate's shadow: at its centre and at its edge, where it is darkest. */
internal const val PLATE_SHADOW_CENTRE=0.1f
internal const val PLATE_SHADOW_EDGE=0.35f

/**
 * The focused tool's light plate, with the tabs' corners, over a soft dark
 * shadow, faded in with [progress]. Brushes are built once per size and nothing is drawn at rest: no layer, no blur effect.
 */
private fun Modifier.toolPlate(progress:()->Float)=drawWithCache{
 val corner=androidx.compose.ui.geometry.CornerRadius(Tv.ControlRadius.toPx())
 val blur=PLATE_BLUR.toPx()
 val c=androidx.compose.ui.geometry.Offset(size.width/2,size.height/2+PLATE_DROP.toPx())
 val r=size.height/2+blur
 val black=androidx.compose.ui.graphics.Color.Black
 // Faint under the see-through plate, so the plate reads light, darkest just past its edge, gone a blur further out.
 val shadow=androidx.compose.ui.graphics.Brush.radialGradient(0f to black.copy(alpha=PLATE_SHADOW_CENTRE),size.height/2/r to black.copy(alpha=PLATE_SHADOW_EDGE),
  1f to androidx.compose.ui.graphics.Color.Transparent,center=c,radius=r)
 val stretch=toolShadowStretch(size.width,size.height,blur)
 onDrawBehind{
  val v=progress().coerceIn(0f,1f)
  if(v>0f){
   scale(stretch,1f,c){drawCircle(shadow,r,c,alpha=v)}
   drawRoundRect(androidx.compose.ui.graphics.Color.White,cornerRadius=corner,alpha=PLATE_ALPHA*v)
  }
 }
}

/** A pill's round shadow stretched so it reaches [blur] past the pill's sides as it does past its top and bottom, not into the next tool. */
internal fun toolShadowStretch(width:Float,height:Float,blur:Float)=((width/2+blur)/(height/2+blur)).coerceAtLeast(1f)

/** A bar icon, white while [white], over the bar's soft halo, which fades out with [lift]. */
@Composable
private fun BarIcon(res:Int,size:androidx.compose.ui.unit.Dp,white:Boolean,lift:()->Float)=
 Image(painterResource(res),null,Modifier.size(size).barHalo(lift),colorFilter=ColorFilter.tint(if(white)Tv.Foreground else BarInk))

/**
 * The one soft shadow of the whole top bar: the tools, Wi-Fi, the clock and the date carry
 * the same gentle blurred dark halo, never a hard offset copy. The tabs use [TextLift] in Focus.kt, which should match it.
 */
internal val BAR_SHADOW=androidx.compose.ui.graphics.Shadow(androidx.compose.ui.graphics.Color.Black.copy(alpha=0.4f),androidx.compose.ui.geometry.Offset(0f,1f),10f)

/**
 * The icon form of [BAR_SHADOW]: a soft round dark halo behind the icon, its brush built once per size (no per-frame
 * allocation) and drawn as a plain gradient, with no layer or blur effect for the TV's weak GPU.
 */
@Composable
internal fun Modifier.barHalo(fade:()->Float={0f}):Modifier{
 val effects=LocalStartEffects.current
 return drawWithCache{
 val c=androidx.compose.ui.geometry.Offset(size.width/2,size.height/2)+BAR_SHADOW.offset
 val r=size.minDimension/2+BAR_SHADOW.blurRadius
 val ink=BAR_SHADOW.color
 val brush=androidx.compose.ui.graphics.Brush.radialGradient(0f to ink,0.6f to ink.copy(alpha=ink.alpha*0.5f),1f to androidx.compose.ui.graphics.Color.Transparent,center=c,radius=r)
 // Fades out as a focused tool's light plate fades in, so the plate is not darkened at its centre.
 onDrawBehind{val a=(1f-fade().coerceIn(0f,1f))*effects();if(a>0f)drawCircle(brush,r,c,alpha=a)}
 }
}

/** Takes no room and centres its content on the corner it is aligned to: a badge over a button's corner. */
internal fun Modifier.corner()=layout{m,_->val p=m.measure(Constraints());layout(0,0){p.place(-p.width/2,-p.height/2)}}

/** Hangs the next-category hint below the Settings rail without taking room. */
internal fun Modifier.hang()=layout{m,_->val p=m.measure(Constraints());layout(0,0){p.placeRelative(0,2.dp.roundToPx())}}

/** Takes no room and puts its content [gap] before the start of what it is aligned to: the LB hint before the first tab. */
internal fun Modifier.before(gap:androidx.compose.ui.unit.Dp)=layout{m,_->val p=m.measure(Constraints());layout(0,p.height){p.placeRelative(-p.width-gap.roundToPx(),0)}}

/** A small accent count on a corner (the bell, an app with notifications): "9+" past nine. */
@Composable
internal fun CountBadge(count:Int,modifier:Modifier=Modifier)=
 Box(modifier.clip(CircleShape).background(Tv.Accent).padding(horizontal=5.dp,vertical=1.dp),contentAlignment=Alignment.Center){
  BasicText(if(count>9)"9+" else count.toString(),style=Tv.Caption.copy(color=Tv.Background,fontWeight=FontWeight.Bold))
 }

/** A small status dot (the bell's unread, Downloads at work). */
@Composable
internal fun Dot(color:androidx.compose.ui.graphics.Color,modifier:Modifier=Modifier)=Box(modifier.size(DOT).background(color,CircleShape))
internal val DOT=7.dp
