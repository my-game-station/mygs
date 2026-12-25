package app.mygs.ui

import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import app.mygs.core.pads.PadReading
import app.mygs.core.pads.PadTest
import app.mygs.core.pads.SECTORS
import app.mygs.core.settings.Choice
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

// Shared by the TV and phone controller test pages.

/** The light bar colours; the first is lit when the page opens. */
val PAD_LIGHTS=listOf(Choice(0x3b82f6,"Blue"),Choice(0xef4444,"Red"),Choice(0x22c55e,"Green"),Choice(0xec4899,"Pink"),Choice(-1,"Off"))

/** Stick [n]'s plot: the reached circle, the recent trail and the live position; [live] is read while drawing. */
@Composable
fun StickPlot(n:Int,test:PadTest,live:()->PadReading,modifier:Modifier){
 val s=test.sticks[n]
 Canvas(modifier){
  // Full reach at 40% of the plot from its centre, as on the desktop.
  val c=Offset(size.width/2,size.height/2);val R=size.width*0.4f
  fun at(x:Float,y:Float)=c+Offset(x*R,y*R)
  drawCircle(MygsColors.Line,R,c,style=Stroke(1.5f,pathEffect=PathEffect.dashPathEffect(floatArrayOf(4f,4f))))
  drawCircle(MygsColors.Line.copy(alpha=0.6f),R/2,c,style=Stroke(1f))
  drawLine(MygsColors.Line.copy(alpha=0.6f),Offset(c.x-R,c.y),Offset(c.x+R,c.y),1f)
  drawLine(MygsColors.Line.copy(alpha=0.6f),Offset(c.x,c.y-R),Offset(c.x,c.y+R),1f)
  val r=live()
  val reach=Path();var first=true
  s.reach.forEachIndexed{i,v->if(v>0){val a=((i+0.5)/SECTORS*2*PI-PI);val p=at((cos(a)*v).toFloat(),(sin(a)*v).toFloat());if(first)reach.moveTo(p.x,p.y) else reach.lineTo(p.x,p.y);first=false}}
  if(!first){reach.close();drawPath(reach,MygsColors.Ok.copy(alpha=0.1f));drawPath(reach,MygsColors.Ok,style=Stroke(1.5f))}
  val trail=Path();s.trail.forEachIndexed{i,(x,y)->val p=at(x,y);if(i==0)trail.moveTo(p.x,p.y) else trail.lineTo(p.x,p.y)}
  drawPath(trail,MygsColors.Accent.copy(alpha=0.55f),style=Stroke(1.2f))
  drawCircle(MygsColors.Foreground,4f,at(r.axes[n*2].coerceIn(-1f,1f),r.axes[n*2+1].coerceIn(-1f,1f)))
 }
}
