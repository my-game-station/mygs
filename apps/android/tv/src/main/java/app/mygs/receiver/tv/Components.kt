package app.mygs.receiver.tv

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.basicMarquee
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.foundation.layout.offset
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mygs.core.library.*
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig
import app.mygs.ui.R

enum class Glyph { PLAY, GRID, DOWNLOAD, DEVICES, PAD, SETTINGS, PLUS, CLOSE, BACK, HOME, INPUT, APPS, ETHERNET, MORE, COPIES, PAUSE, RETRY }

/** Small line icons drawn on a Canvas (no bitmap, no font). */
@Composable
fun GlyphIcon(glyph:Glyph,size:Dp=20.dp,color:Color=Tv.Foreground){
 // Back points against the reading direction.
 val flip=glyph==Glyph.BACK&&androidx.compose.ui.platform.LocalLayoutDirection.current==androidx.compose.ui.unit.LayoutDirection.Rtl
 Canvas(Modifier.size(size).graphicsLayer{scaleX=if(flip)-1f else 1f}){
  val w=this.size.width;val s=w/24f;val stroke=Stroke(width=2f*s,cap=androidx.compose.ui.graphics.StrokeCap.Round,join=androidx.compose.ui.graphics.StrokeJoin.Round)
  when(glyph){
   Glyph.PLAY->drawPath(Path().apply{moveTo(7*s,4*s);lineTo(20*s,12*s);lineTo(7*s,20*s);close()},color)
   Glyph.GRID->listOf(3f to 3f,13f to 3f,3f to 13f,13f to 13f).forEach{(x,y)->drawRoundRect(color,Offset(x*s,y*s),androidx.compose.ui.geometry.Size(8*s,8*s),androidx.compose.ui.geometry.CornerRadius(2*s),style=stroke)}
   Glyph.DOWNLOAD->drawPath(Path().apply{
    moveTo(12*s,3*s);lineTo(12*s,15*s)
    moveTo(7*s,10*s);lineTo(12*s,15*s);lineTo(17*s,10*s)
    moveTo(4*s,16*s);lineTo(4*s,21*s);lineTo(20*s,21*s);lineTo(20*s,16*s)
   },color,style=stroke)
   Glyph.DEVICES->{drawRoundRect(color,Offset(2*s,4*s),androidx.compose.ui.geometry.Size(20*s,13*s),androidx.compose.ui.geometry.CornerRadius(2*s),style=stroke);drawLine(color,Offset(8*s,21*s),Offset(16*s,21*s),2*s);drawLine(color,Offset(12*s,17*s),Offset(12*s,21*s),2*s)}
   Glyph.PAD->{drawRoundRect(color,Offset(2*s,6*s),androidx.compose.ui.geometry.Size(20*s,12*s),androidx.compose.ui.geometry.CornerRadius(6*s),style=stroke);drawLine(color,Offset(6*s,12*s),Offset(10*s,12*s),2*s);drawLine(color,Offset(8*s,10*s),Offset(8*s,14*s),2*s);drawCircle(color,1.3f*s,Offset(15*s,11*s));drawCircle(color,1.3f*s,Offset(18*s,13*s))}
   Glyph.SETTINGS->{drawCircle(color,3.2f*s,Offset(12*s,12*s),style=stroke);for(i in 0 until 8){val a=Math.toRadians(i*45.0);val c=Offset(12*s,12*s);drawLine(color,c+Offset((6.5*s*Math.cos(a)).toFloat(),(6.5*s*Math.sin(a)).toFloat()),c+Offset((9.5*s*Math.cos(a)).toFloat(),(9.5*s*Math.sin(a)).toFloat()),2.4f*s)};drawCircle(color,6.5f*s,Offset(12*s,12*s),style=stroke)}
   Glyph.PLUS->{drawLine(color,Offset(12*s,5*s),Offset(12*s,19*s),2*s);drawLine(color,Offset(5*s,12*s),Offset(19*s,12*s),2*s)}
   Glyph.CLOSE->{drawLine(color,Offset(6*s,6*s),Offset(18*s,18*s),2*s);drawLine(color,Offset(18*s,6*s),Offset(6*s,18*s),2*s)}
   Glyph.BACK->drawPath(Path().apply{moveTo(15*s,5*s);lineTo(8*s,12*s);lineTo(15*s,19*s)},color,style=stroke)
   // A house: roof and walls, with a door.
   Glyph.HOME->drawPath(Path().apply{moveTo(3*s,11*s);lineTo(12*s,3*s);lineTo(21*s,11*s);moveTo(5*s,9.5f*s);lineTo(5*s,21*s);lineTo(19*s,21*s);lineTo(19*s,9.5f*s);moveTo(10*s,21*s);lineTo(10*s,15*s);lineTo(14*s,15*s);lineTo(14*s,21*s)},color,style=stroke)
   // An HDMI plug: the trapezoid socket on a cable.
   Glyph.INPUT->{drawPath(Path().apply{moveTo(3*s,7*s);lineTo(21*s,7*s);lineTo(21*s,11*s);lineTo(18*s,14*s);lineTo(6*s,14*s);lineTo(3*s,11*s);close()},color,style=stroke);drawLine(color,Offset(12*s,14*s),Offset(12*s,21*s),2*s)}
   // Ethernet: three linked boxes.
   Glyph.ETHERNET->{drawRoundRect(color,Offset(9*s,3*s),androidx.compose.ui.geometry.Size(6*s,5*s),androidx.compose.ui.geometry.CornerRadius(1*s),style=stroke)
    drawRoundRect(color,Offset(3*s,16*s),androidx.compose.ui.geometry.Size(6*s,5*s),androidx.compose.ui.geometry.CornerRadius(1*s),style=stroke)
    drawRoundRect(color,Offset(15*s,16*s),androidx.compose.ui.geometry.Size(6*s,5*s),androidx.compose.ui.geometry.CornerRadius(1*s),style=stroke)
    drawPath(Path().apply{moveTo(12*s,8*s);lineTo(12*s,12*s);moveTo(6*s,16*s);lineTo(6*s,12*s);lineTo(18*s,12*s);lineTo(18*s,16*s)},color,style=stroke)}
   Glyph.APPS->listOf(3f to 3f,10f to 3f,17f to 3f,3f to 10f,10f to 10f,17f to 10f,3f to 17f,10f to 17f,17f to 17f).forEach{(x,y)->drawRoundRect(color,Offset(x*s,y*s),androidx.compose.ui.geometry.Size(4*s,4*s),androidx.compose.ui.geometry.CornerRadius(1*s))}
   Glyph.MORE->listOf(5f,12f,19f).forEach{y->drawCircle(color,1.8f*s,Offset(12*s,y*s))}
   // Two stacked cards: another copy of the same game.
   Glyph.COPIES->{drawRoundRect(color,Offset(8*s,8*s),androidx.compose.ui.geometry.Size(13*s,13*s),androidx.compose.ui.geometry.CornerRadius(2*s),style=stroke)
    drawPath(Path().apply{moveTo(4*s,16*s);lineTo(4*s,5*s);quadraticTo(4*s,3*s,6*s,3*s);lineTo(16*s,3*s)},color,style=stroke)}
   Glyph.PAUSE->{drawLine(color,Offset(9*s,5*s),Offset(9*s,19*s),2.4f*s);drawLine(color,Offset(15*s,5*s),Offset(15*s,19*s),2.4f*s)}
   // Lucide rotate-cw: an open circle with its arrow head at the top right.
   Glyph.RETRY->{drawArc(color,-40f,310f,false,Offset(4*s,4*s),androidx.compose.ui.geometry.Size(16*s,16*s),style=stroke)
    drawPath(Path().apply{moveTo(20*s,3*s);lineTo(20*s,8*s);lineTo(15*s,8*s)},color,style=stroke)}
  }
 }
}

/** True inside a focused setting row while motion is not reduced: [Txt] lines there that do not fit scroll sideways. */
val LocalMarquee=compositionLocalOf{false}

/** Text cut with an ellipsis; one line inside a focused row scrolls instead, after a short pause, while it stays focused. */
@Composable
fun Txt(text:String,style:androidx.compose.ui.text.TextStyle=Tv.Row,modifier:Modifier=Modifier,maxLines:Int=1)=
 BasicText(text,if(maxLines==1&&LocalMarquee.current)modifier.basicMarquee(iterations=Int.MAX_VALUE) else modifier,style=style,maxLines=maxLines,overflow=TextOverflow.Ellipsis)

/** Tracks focus on a row (place it before the row's focus target) and lets its one-line texts scroll while focused. */
@Composable
fun MarqueeRow(modifier:Modifier,content:@Composable (Modifier)->Unit){
 var focused by remember{mutableStateOf(false)}
 val moving=focused&&!LocalTvUi.current.reduced
 CompositionLocalProvider(LocalMarquee provides moving){content(modifier.onFocusChanged{focused=it.isFocused})}
}


enum class ButtonKind { PRIMARY, SECONDARY, DANGER }

/**
 * A button: icon and verb, at [Tv.ControlRadius]. Primary is filled with the accent (the blue Play). [armed] grows it and
 * lightens its fill while focus is elsewhere (the Shelf's main button).
 */
@Composable
fun TvButton(text:String,onClick:()->Unit,modifier:Modifier=Modifier,kind:ButtonKind=ButtonKind.SECONDARY,glyph:Glyph?=null,busy:Boolean=false,armed:Boolean=false){
 val reduced=LocalTvUi.current.reduced
 val focus=rememberFocusProgress()
 val (fill,ink)=when(kind){ButtonKind.PRIMARY->Tv.Accent to Tv.OnAccent;ButtonKind.SECONDARY->Tv.Raised to Tv.Foreground;ButtonKind.DANGER->Tv.DangerFill to Color.White}
 val shownInk=ink
 val r=Tv.ControlRadius
 // Eased like the focus look, so handing over to it (Down to this button) cross-fades with no shrink.
 val a=animateFloatAsState(if(armed)1f else 0f,if(reduced)Motion.micro() else Motion.peer(),label="armed")
 Row(modifier.heightIn(min=44.dp).tvFocus(onClick,radius=r,grow=0.08f,kind=FocusLook.ROW,progress=focus)
  .graphicsLayer{val g=1f+(if(reduced)0f else 0.08f)*a.value;scaleX=g;scaleY=g}
  .drawWithContent{drawContent();val v=a.value;if(v>0f)drawRoundRect(Tv.Foreground.copy(alpha=0.16f*v),cornerRadius=androidx.compose.ui.geometry.CornerRadius(r.toPx()))}.clip(RoundedCornerShape(r))
  .drawBehind{drawRect(fill)}.padding(horizontal=20.dp),
  // Centred: a button given a width (a pairing card's equal buttons) keeps its label in the middle.
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp,Alignment.CenterHorizontally)){
  if(busy)Spinner(18.dp,shownInk) else glyph?.let{GlyphIcon(it,18.dp,shownInk)}
  Txt(text,Tv.Row.copy(color=shownInk,fontWeight=androidx.compose.ui.text.font.FontWeight.SemiBold))
 }
}

/**
 * A window's button. MyGS Launcher has no ring, so the strong fill is the focus: the focused
 * button is blue, a [ButtonKind.DANGER] one red; the others are grey, the dangerous one with red text. MyGS TV: [TvButton].
 */
@Composable
fun WindowButton(text:String,onClick:()->Unit,modifier:Modifier=Modifier,kind:ButtonKind=ButtonKind.SECONDARY,maxLines:Int=1){
 if(!BuildConfig.LAUNCHER){TvButton(text,onClick,modifier,kind);return}
 val danger=kind==ButtonKind.DANGER
 val focus=rememberFocusProgress()
 // The words change colour once, halfway through the fill, so a focus move composes each button once.
 val lit by remember(focus){derivedStateOf{focus.value>0.5f}}
 val strong=if(danger)Tv.DangerFill else Tv.Accent
 Box(modifier.heightIn(min=44.dp).tvFocus(onClick,radius=Tv.ControlRadius,grow=0.02f,kind=FocusLook.FILL,progress=focus).clip(RoundedCornerShape(Tv.ControlRadius))
  .drawBehind{drawRect(androidx.compose.ui.graphics.lerp(Tv.Raised,strong,focus.value.coerceIn(0f,1f)))}.padding(horizontal=8.dp,vertical=4.dp),contentAlignment=Alignment.Center){
  Txt(text,Tv.Row.copy(color=windowInk(danger,lit),fontWeight=androidx.compose.ui.text.font.FontWeight.SemiBold,textAlign=androidx.compose.ui.text.style.TextAlign.Center),maxLines=maxLines)
 }
}
/** The words on a [WindowButton]: readable on its fill (WCAG AA) focused and not. */
internal fun windowInk(danger:Boolean,focused:Boolean)=when{!focused->if(danger)Tv.Danger else Tv.Foreground;danger->Color.White;else->Tv.OnAccent}

/** A row that opens something or shows a value. */
@Composable
fun InfoRow(label:String,value:String,modifier:Modifier=Modifier,onClick:(()->Unit)?=null)=SettingRow(label,modifier,onClick){Txt(value,Tv.Row.copy(color=Tv.Muted))}

/** A section heading above a group of rows or tiles. */
@Composable
fun SectionTitle(text:String,modifier:Modifier=Modifier)=Txt(text,Tv.Caption.copy(fontWeight=androidx.compose.ui.text.font.FontWeight.SemiBold),modifier.padding(top=12.dp,bottom=6.dp))

@Composable
fun Logo(height:Dp=28.dp){
 Image(painterResource(R.drawable.mygs_logo),"MyGS",Modifier.height(height),colorFilter=null as ColorFilter?)
}

/** A status dot and its word ([app.mygs.core.library.trustState]): Online, Offline, Checking, Removed. */
@Composable
fun StatusDot(word:String){
 val color=when(word){"Online"->Tv.Ok;"Checking"->Tv.Warn;"Removed"->Tv.Danger;else->Tv.Muted}
 Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
  Box(Modifier.size(8.dp).clip(CircleShape).background(color))
  Txt(word,Tv.Caption)
 }
}
