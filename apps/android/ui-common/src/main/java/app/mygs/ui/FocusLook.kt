package app.mygs.ui

import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/** The focus ring's gap outside an item and its width, shared by the TV and the phone. */
val RING_GAP=4.dp
val RING_WIDTH=3.dp
/** Room the ring needs outside an item that does not grow; a growing item also needs its growth. */
val RING_ROOM=RING_GAP+RING_WIDTH

/**
 * The MyGS focus look drawn over an item: an [accent] tint at [radius] and, with [ring],
 * a [foreground] ring just outside the edge, both at [tint] and [ringAlpha] (0..1). One stroke, no shadow, no offscreen pass.
 */
fun DrawScope.focusLook(radius:Dp,tint:Float,ringAlpha:Float,accent:Color,foreground:Color,ring:Boolean=true){
 val r=radius.cornerPx(this,size)
 drawRoundRect(accent.copy(alpha=0.12f*tint),cornerRadius=CornerRadius(r,r))
 if(ring){
  val gap=RING_GAP.toPx();val w=RING_WIDTH.toPx();val o=gap+w/2
  drawRoundRect(foreground.copy(alpha=ringAlpha),topLeft=Offset(-o,-o),size=Size(size.width+2*o,size.height+2*o),cornerRadius=CornerRadius(r+o,r+o),style=Stroke(w))
 }
}
