package app.mygs.ui

import androidx.compose.foundation.layout.Spacer
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.DrawStyle
import androidx.compose.ui.graphics.drawscope.Fill
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import kotlin.math.min
import app.mygs.core.pads.*

// A controller drawn as its real model, ported from the desktop's components/PadArt.svelte:
// the traced outline and every control in that model's place (PadModels.kt), as a line
// drawing. With a reading, pressed parts fill with the accent, sticks move and triggers fill
// by how far they are pulled; buttons pressed once on the test page get a green outline.
// Readings are taken in the draw phase only, so a live controller redraws without recomposing.

private fun parse(d:String):Path=PathParser().parsePathString(d).toPath()

/** A model's paths, parsed once per family for the life of the process. */
private class ArtPaths(m:PadModel){
 val body=parse(m.body);val plate=m.plate?.let(::parse);val bumper=parse(m.bumper);val trigger=parse(m.trigger)
 val seams=m.seams.map(::parse);val touchpad=m.touchpad?.let(::parse);val strips=m.strips.map(::parse)
}
private val artPaths=HashMap<String,ArtPaths>()
private val arrowKey by lazy{parse("M-6.6 -16.4Q-6.6 -18.8 -4.2 -18.8L4.2 -18.8Q6.6 -18.8 6.6 -16.4L6.6 -9.6L0 -3L-6.6 -9.6Z")}
private val arrowMark by lazy{parse("M0 -15.6L2.2 -12.6L-2.2 -12.6Z")}

private val Ink=MygsColors.Foreground.copy(alpha=0.62f)
private val Faint=MygsColors.Foreground.copy(alpha=0.34f)
private val PartFill=MygsColors.Background.copy(alpha=0.3f)
private val OnFill=MygsColors.Accent.copy(alpha=0.45f)
private val Info=MygsColors.Accent
// Strokes are built once: a live controller redraws the art on every input event.
private val line12=Stroke(1.2f,join=StrokeJoin.Round)
private val line16=Stroke(1.6f,join=StrokeJoin.Round)
private val line11=Stroke(1.1f,join=StrokeJoin.Round)
private val dashed09=Stroke(0.9f,join=StrokeJoin.Round,pathEffect=PathEffect.dashPathEffect(floatArrayOf(1.6f,1.2f)))
private val thin=Stroke(1f)
private val markStroke=Stroke(1.1f,cap=StrokeCap.Round,join=StrokeJoin.Round)
private val FACE_TINTS=listOf(MygsColors.Ok,MygsColors.Danger,Info,MygsColors.Warn)
private val TOP_EDGE=listOf(Triple(PadButton.LB,PadButton.LT,false),Triple(PadButton.RB,PadButton.RT,true))
private val PADDLES=listOf(Triple(PadButton.BACK_LEFT,PadButton.FN_LEFT,false),Triple(PadButton.BACK_RIGHT,PadButton.FN_RIGHT,true))

/** The drawing's view: 240 x 170. */
const val PAD_ART_RATIO=240f/170f

/**
 * One controller model. [reading] and [tested] are read while drawing; pass `{ null }` for a
 * still icon (the Devices tiles). [light] is the light bar colour, null for the default.
 */
@Composable
fun PadArt(family:String,modifier:Modifier,reading:()->PadReading?={null},tested:()->BooleanArray?={null},light:()->Color?={null},labels:Boolean=true){
 val measurer=rememberTextMeasurer()
 Spacer(modifier.drawWithCache{
  val m=padModel(family)
  val paths=artPaths.getOrPut(family){ArtPaths(m)}
  val k=min(size.width/240f,size.height/170f)
  // Text is measured at view units, then scaled with the drawing.
  val layout=layoutOf(family)
  val faceLabels=when(layout){PadLayout.XBOX->listOf("A","B","X","Y");PadLayout.NINTENDO->listOf("B","A","Y","X");else->null}
  val faceText=if(labels)faceLabels?.map{measurer.measure(it,TextStyle(color=Ink,fontSize=(m.faceR*1.3f).toSp(),fontWeight=FontWeight.Bold))} else null
  val signText=if(m.menu==PadMenu.SIGN)listOf("−","+").map{measurer.measure(it,TextStyle(color=Ink,fontSize=8f.toSp(),fontWeight=FontWeight.Bold))} else null
  onDrawBehind{
   val r=reading();val done=tested()
   translate((size.width-240f*k)/2,(size.height-170f*k)/2){
    scale(k,Offset.Zero){drawModel(family,m,paths,layout,r,done,light(),faceText,signText)}
   }
  }
 })
}

private fun DrawScope.drawModel(family:String,m:PadModel,p:ArtPaths,layout:PadLayout,r:PadReading?,done:BooleanArray?,lightColor:Color?,faceText:List<TextLayoutResult>?,signText:List<TextLayoutResult>?){
 fun pressed(i:Int)=(r?.buttons?.getOrNull(i)?:0f)>0.5f
 fun tested(i:Int)=done?.getOrNull(i)==true
 fun value(i:Int)=(r?.buttons?.getOrNull(i)?:0f).coerceIn(0f,1f)
 fun axis(i:Int)=(r?.axes?.getOrNull(i)?:0f).coerceIn(-1f,1f)
 /** A control: its fill, then its outline; pressed fills with the accent, tested outlines green. */
 fun key(i:Int?,tint:Color?=null,style:Stroke=line12,draw:(Color,DrawStyle)->Unit){
  val on=i!=null&&pressed(i)
  draw(if(on)OnFill else PartFill,Fill)
  val stroke=when{on->MygsColors.Accent;tint!=null->tint;i!=null&&tested(i)->MygsColors.Ok;else->Ink}
  draw(stroke,style)
 }
 fun mirrored(block:DrawScope.()->Unit){scale(-1f,1f,Offset(120f,0f)){block()}}
 val lightInk=when(lightColor){null->Info;Color.Transparent->MygsColors.Line;else->lightColor}

 // Triggers, then bumpers, on the top edge. A trigger fills by how far it is pulled.
 for((bumper,trigger,flip) in TOP_EDGE){
  val side:DrawScope.()->Unit={
   key(null,if(tested(trigger))MygsColors.Ok else null){c,s->drawPath(p.trigger,c,style=s)}
   drawPath(p.trigger,MygsColors.Accent,alpha=value(trigger))
   key(bumper){c,s->drawPath(p.bumper,c,style=s)}
  }
  if(flip)mirrored(side) else side()
 }

 drawPath(p.body,MygsColors.Foreground.copy(alpha=if(m.dark)0.07f else 0.04f))
 drawPath(p.body,Ink,style=line16)
 p.plate?.let{drawPath(it,MygsColors.Foreground.copy(alpha=0.05f));drawPath(it,Ink,style=line11)}
 p.seams.forEach{s->drawPath(s,Faint,style=thin);mirrored{drawPath(s,Faint,style=thin)}}
 if(m.paddles){
  // Edge: back paddles under the grips, Fn buttons under the sticks.
  for((back,fn,flip) in PADDLES){
   val side:DrawScope.()->Unit={
    drawLine(if(pressed(back))MygsColors.Accent else Ink,Offset(61f,120f),Offset(55f,137f),3f,StrokeCap.Round)
    key(fn){c,s->drawRoundRect(c,Offset(m.ls.x-5,m.ls.y+m.well+2),Size(10f,3.5f),CornerRadius(1.75f),style=s)}
   }
   if(flip)mirrored(side) else side()
  }
 }
 m.bowls.forEach{(x,y,rad)->drawCircle(Faint,rad,Offset(x,y),style=thin)}
 if(m.pods>0){drawCircle(Faint,m.pods,m.dpad,style=thin);drawCircle(Faint,m.pods,m.face,style=thin)}
 p.touchpad?.let{tp->
  key(PadButton.TOUCH){c,s->drawPath(tp,c,style=s)}
  p.strips.forEach{drawPath(it,lightInk,alpha=0.85f,style=Stroke(1.2f,cap=StrokeCap.Round))}
  // Touch points, 0 to 1 across the touchpad.
  r?.touches?.forEach{t->t?.let{
   val c=Offset(84+it.x*72,19+it.y*34)
   drawCircle(MygsColors.Accent,3.5f,c);drawCircle(MygsColors.Foreground,3.5f,c,style=Stroke(0.8f))
  }}
 }
 m.lightbar?.let{(x1,y,x2)->drawLine(lightInk,Offset(x1,y),Offset(x2,y),2f,StrokeCap.Round,alpha=0.85f)}
 m.speaker?.let{sp->
  for(dx in listOf(-6f,-3f,0f,3f,6f))drawCircle(Faint,0.8f,Offset(sp.x+dx,sp.y-1.6f))
  for(dx in listOf(-4.5f,-1.5f,1.5f,4.5f))drawCircle(Faint,0.8f,Offset(sp.x+dx,sp.y+1.4f))
 }

 // D-pad: separate arrow keys, a cross, or a cross on a disc.
 translate(m.dpad.x,m.dpad.y){
  if(m.dpadStyle==PadDpad.SPLIT)scale(m.dpadScale,Offset.Zero){
   for((i,turn) in listOf(PadButton.UP to 0f,PadButton.RIGHT to 90f,PadButton.DOWN to 180f,PadButton.LEFT to 270f))rotate(turn,Offset.Zero){
    key(i){c,s->drawPath(arrowKey,c,style=s)}
    drawPath(arrowMark,Ink)
   }
  } else {
   if(m.dpadStyle==PadDpad.DISC)drawCircle(Faint,m.dpadR,Offset.Zero,style=thin)
   scale(if(m.dpadStyle==PadDpad.DISC)min(1f,m.dpadR/17f) else 0.9f,Offset.Zero){
    for((i,x,y,wh) in listOf(Arm(PadButton.UP,-4.5f,-15f,Size(9f,11f)),Arm(PadButton.DOWN,-4.5f,4f,Size(9f,11f)),Arm(PadButton.LEFT,-15f,-4.5f,Size(11f,9f)),Arm(PadButton.RIGHT,4f,-4.5f,Size(11f,9f))))
     key(i){c,s->drawRoundRect(c,Offset(x,y),wh,CornerRadius(2f),style=s)}
    drawRect(PartFill,Offset(-4.5f,-4.5f),Size(9f,9f))
   }
  }
 }

 // Face buttons: south, east, west, north. The Xbox 360 rings its buttons in their colours.
 val faceAt=listOf(Offset(0f,m.faceGap),Offset(m.faceGap,0f),Offset(-m.faceGap,0f),Offset(0f,-m.faceGap))
 translate(m.face.x,m.face.y){
  faceAt.forEachIndexed{i,at->
   val tint=if(family=="xbox_360")FACE_TINTS[i] else null
   key(i,tint,if(tint!=null)line16 else line12){c,s->drawCircle(c,m.faceR,at,style=s)}
   if(layout==PadLayout.PLAYSTATION){
    val rr=m.faceR;val st=markStroke
    when(i){
     0->{val a=rr*0.42f;drawLine(Info,at+Offset(-a,-a),at+Offset(a,a),1.1f,StrokeCap.Round);drawLine(Info,at+Offset(a,-a),at+Offset(-a,a),1.1f,StrokeCap.Round)}
     1->drawCircle(MygsColors.Danger,rr*0.5f,at,style=st)
     2->drawRect(MygsColors.Accent,at-Offset(rr*0.44f,rr*0.44f),Size(rr*0.88f,rr*0.88f),style=st)
     else->drawPath(Path().apply{moveTo(at.x,at.y-rr*0.56f);lineTo(at.x+rr*0.56f,at.y+rr*0.4f);lineTo(at.x-rr*0.56f,at.y+rr*0.4f);close()},MygsColors.Ok,style=st)
    }
   } else faceText?.getOrNull(i)?.let{t->
    drawText(t,color=if(layout==PadLayout.XBOX)FACE_TINTS[i] else Ink,topLeft=at-Offset(t.size.width/2f,t.size.height/2f))
   }
  }
 }

 // Sticks: the cap follows the axes and fills when clicked.
 val travel=m.well-m.cap+2
 for((at,a,click) in listOf(Triple(m.ls,0,PadButton.LS),Triple(m.rs,2,PadButton.RS))){
  drawCircle(Faint,m.well,at,style=thin)
  val c=at+Offset(axis(a)*travel,axis(a+1)*travel)
  key(click){col,s->drawCircle(col,m.cap,c,style=s)}
  drawCircle(Faint,m.cap*0.62f,c,style=thin)
 }

 // Menu buttons, Share or Capture, Home, mute.
 val ps5=family=="dualsense"||family=="dualsense_edge"
 for((at,i) in listOf(m.select to PadButton.SELECT,m.start to PadButton.START)){
  when(m.menu){
   PadMenu.PILL->{
    key(i){c,s->drawRoundRect(c,Offset(at.x-2.5f,at.y-4.5f),Size(5f,9f),CornerRadius(2.5f),style=s)}
    if(ps5){
     // Create has three rays above it, Options three bars.
     val (x,y)=at
     val ticks=if(i==PadButton.SELECT)listOf(Offset(x-2.6f,y-6.6f) to Offset(x-3.6f,y-8.2f),Offset(x,y-7f) to Offset(x,y-8.8f),Offset(x+2.6f,y-6.6f) to Offset(x+3.6f,y-8.2f))
      else listOf(6.4f,7.6f,8.8f).map{d->Offset(x-2,y-d) to Offset(x+2,y-d)}
     ticks.forEach{(a,b)->drawLine(Faint,a,b,0.7f,StrokeCap.Round)}
    }
   }
   PadMenu.SIGN->{
    key(i){c,s->drawCircle(c,4.2f,at,style=s)}
    signText?.getOrNull(if(i==PadButton.SELECT)0 else 1)?.let{t->drawText(t,topLeft=at-Offset(t.size.width/2f,t.size.height/2f))}
   }
   PadMenu.DOT->key(i){c,s->drawCircle(c,3.8f,at,style=s)}
  }
 }
 m.share?.let{at->
  if(m.shareSquare)key(null){c,s->drawRoundRect(c,at-Offset(3.5f,3.5f),Size(7f,7f),CornerRadius(1.5f),style=s)}
  else key(null){c,s->drawRoundRect(c,at-Offset(4.5f,2.8f),Size(9f,5.6f),CornerRadius(2.8f),style=s)}
 }
 m.mute?.let{at->key(PadButton.MUTE,style=dashed09){c,s->drawRoundRect(c,at-Offset(5f,1.5f),Size(10f,3f),CornerRadius(1.5f),style=s)}}
 if(m.homeStyle==PadHome.GUIDE)key(null){c,s->drawCircle(c,m.homeR+2.5f,m.home,style=s)}
 key(PadButton.HOME){c,s->drawCircle(c,m.homeR,m.home,style=s)}
 if(m.homeStyle==PadHome.XBOX||m.homeStyle==PadHome.GUIDE){
  val h=m.homeR*0.5f
  drawLine(Ink,m.home+Offset(-h,-h),m.home+Offset(h,h),1.4f,StrokeCap.Round)
  drawLine(Ink,m.home+Offset(h,-h),m.home+Offset(-h,h),1.4f,StrokeCap.Round)
 }
}

private data class Arm(val i:Int,val x:Float,val y:Float,val size:Size)

/** Key rows of the keyboard drawing as relative widths; [keyWidths] fits each row to [KEYS_WIDTH]. */
internal val KEY_ROWS=listOf(
 List(10){1f},
 listOf(1.5f)+List(8){1f}+listOf(1.5f),
 listOf(1.9f)+List(7){1f}+listOf(1.9f),
 listOf(1.4f,1.4f,6f,1.4f,1.4f),
)
internal const val KEY_GAP=3.2f
internal const val KEY_LEFT=20f
internal const val KEYS_WIDTH=142f
/** One row's key widths in view units: with the gaps they fill [KEYS_WIDTH]. */
internal fun keyWidths(weights:List<Float>):List<Float>{val unit=(KEYS_WIDTH-KEY_GAP*(weights.size-1))/weights.sum();return weights.map{it*unit}}
internal const val KEY_H=14f

/**
 * Keyboard and mouse, drawn in the controllers' style: the same 240 x 170 view,
 * outline, ink and stroke widths as [PadArt], so a Keyboard & mouse virtual controller sits beside the pads.
 * New MIT drawing.
 */
@Composable
fun KeyboardMouseArt(modifier:Modifier){
 Spacer(modifier.drawWithCache{
  val k=min(size.width/240f,size.height/170f)
  onDrawBehind{
   translate((size.width-240f*k)/2,(size.height-170f*k)/2){scale(k,Offset.Zero){drawKeyboardMouse()}}
  }
 })
}

private fun DrawScope.drawKeyboardMouse(){
 val body=MygsColors.Foreground.copy(alpha=0.04f)
 // Keyboard: the case, then four rows of keys, the last with the space bar.
 val caseTop=Offset(10f,48f);val caseSize=Size(162f,93f);val caseR=CornerRadius(10f,10f)
 drawRoundRect(body,caseTop,caseSize,caseR)
 drawRoundRect(Ink,caseTop,caseSize,caseR,style=line16)
 KEY_ROWS.forEachIndexed{row,weights->
  var x=KEY_LEFT;val y=58f+row*(KEY_H+KEY_GAP+2.4f)
  keyWidths(weights).forEach{w->
   drawRoundRect(PartFill,Offset(x,y),Size(w,KEY_H),CornerRadius(2.5f,2.5f))
   drawRoundRect(Ink,Offset(x,y),Size(w,KEY_H),CornerRadius(2.5f,2.5f),style=line12)
   x+=w+KEY_GAP
  }
 }
 // Mouse: the shell, the split between its buttons, the wheel, and its cable.
 val mouseTop=Offset(186f,62f);val mouseSize=Size(44f,78f);val mouseR=CornerRadius(22f,22f)
 drawPath(Path().apply{moveTo(208f,62f);cubicTo(208f,44f,196f,40f,186f,30f)},Faint,style=line12)
 drawRoundRect(body,mouseTop,mouseSize,mouseR)
 drawRoundRect(Ink,mouseTop,mouseSize,mouseR,style=line16)
 drawLine(Faint,Offset(208f,62f),Offset(208f,92f),1f)
 drawLine(Faint,Offset(186.5f,92f),Offset(229.5f,92f),1f)
 drawRoundRect(PartFill,Offset(204.5f,70f),Size(7f,14f),CornerRadius(3.5f,3.5f))
 drawRoundRect(Ink,Offset(204.5f,70f),Size(7f,14f),CornerRadius(3.5f,3.5f),style=line12)
}
