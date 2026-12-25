package app.mygs.ui

import androidx.compose.foundation.layout.Spacer
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.withTransform
import kotlin.math.min

private val Line=Color(0xFFF3F6FA)
private const val BODY=0.06f
private const val EDGE=0.7f
private const val FINE=0.36f

/**
 * The PC app's drawing of a device (apps/desktop-native/assets/devices/<kind>.svg, 240 x 170 as [PadArt]) by its [kind] in the
 * group. Its [color] in the group lights the screen; without one the accent does, fainter.
 */
@Composable
fun DeviceArt(kind:String,color:Color?,modifier:Modifier)=Spacer(modifier.drawBehind{
 val k=min(size.width/240f,size.height/170f)
 withTransform({translate((size.width-240*k)/2,(size.height-170*k)/2);scale(k,k,Offset.Zero)}){
  val lit=(color?:MygsColors.Accent).copy(alpha=if(color!=null)0.4f else 0.16f)
  when(kind){
   "phone"->{body(80f,6f,80f,158f,13f);screen(86f,13f,68f,144f,8f,lit);ring(120f,20f,2.6f,EDGE);stroke(163f,48f,163f,74f,2f);stroke(108f,151f,132f,151f,1f,FINE)}
   "tablet"->{body(64f,8f,112f,154f,11f);screen(72f,17f,96f,136f,5f,lit);ring(120f,12.5f,1.6f,EDGE);stroke(179f,34f,179f,52f,2f)}
   "tv"->{body(16f,18f,208f,114f,6f);screen(22f,24f,196f,102f,3f,lit);stroke(58f,132f,50f,148f,2.4f);stroke(182f,132f,190f,148f,2.4f);stroke(112f,129f,128f,129f,1f,FINE)}
   else->{
    body(22f,16f,136f,88f,7f);screen(29f,23f,122f,74f,3f,lit)
    val foot=Path().apply{moveTo(80f,104f);lineTo(76f,128f);lineTo(104f,128f);lineTo(100f,104f)}
    drawPath(foot,Line,BODY);drawPath(foot,Line,EDGE,Stroke(1.6f,join=StrokeJoin.Round))
    stroke(60f,130f,120f,130f,2.4f)
    body(174f,22f,48f,112f,6f);screen(180f,29f,36f,98f,3f,null)
    for(y in listOf(52f,88f)){ring(198f,y,14f,EDGE);ring(198f,y,5f,FINE)}
    drawLine(color?:MygsColors.Accent,Offset(184f,116f),Offset(212f,116f),2f,StrokeCap.Round)
   }
  }
 }
})

private fun DrawScope.box(x:Float,y:Float,w:Float,h:Float,r:Float,ink:Color,alpha:Float,line:Float?)=
 drawRoundRect(ink,Offset(x,y),Size(w,h),CornerRadius(r,r),line?.let{Stroke(it)}?:androidx.compose.ui.graphics.drawscope.Fill,alpha)
private fun DrawScope.body(x:Float,y:Float,w:Float,h:Float,r:Float){box(x,y,w,h,r,Line,BODY,null);box(x,y,w,h,r,Line,EDGE,1.6f)}
private fun DrawScope.screen(x:Float,y:Float,w:Float,h:Float,r:Float,lit:Color?){lit?.let{box(x,y,w,h,r,it,1f,null)};box(x,y,w,h,r,Line,FINE,1f)}
private fun DrawScope.ring(x:Float,y:Float,r:Float,alpha:Float)=drawCircle(Line,r,Offset(x,y),alpha,Stroke(1f))
private fun DrawScope.stroke(x:Float,y:Float,toX:Float,toY:Float,width:Float,alpha:Float=EDGE)=drawLine(Line,Offset(x,y),Offset(toX,toY),width,StrokeCap.Round,alpha=alpha)
