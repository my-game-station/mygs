package app.mygs.ui

import android.graphics.BlurMaskFilter
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.graphics.Paint
import androidx.compose.ui.graphics.PaintingStyle
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.draw.drawWithCache

/** The ring's breathing: 1 down to [RING_LOW] and back, linear, one loop in [RING_LOOP_MS] (the desktop's pulse). */
const val RING_LOOP_MS=1300
const val RING_LOW=0.35f

/** Alpha at loop phase [p] (0 to 1): a triangle wave, full at both ends, [RING_LOW] halfway. */
fun ringAlpha(p:Float):Float = 1f-(1f-RING_LOW)*(1f-kotlin.math.abs(2f*p-1f))

/** Nobody can see the lights (a screen kept composed off screen): the ring, the [LiveDot], the [Spinner] and a job's glide hold still and ask for no frames. */
val LocalLightsStill=androidx.compose.runtime.compositionLocalOf{false}

@Composable
private fun ringBreath(still:Boolean):State<Float> =
 if(still)remember{mutableFloatStateOf(1f)}
 else rememberInfiniteTransition(label="ring").animateFloat(0f,1f,infiniteRepeatable(tween(RING_LOOP_MS,easing=LinearEasing),RepeatMode.Restart),label="ring")
  .let{phase->remember(phase){androidx.compose.runtime.derivedStateOf{ringAlpha(phase.value)}}}

/**
 * A game playing on a device of the group: a 3 dp green ring on the cover's corners with an 18 dp green glow outside it,
 * both breathing like the recording light. Put it before the cover's clip so the glow shows;
 * still at full strength under Reduce motion. Read in the draw phase: the breathing does not recompose.
 */
fun Modifier.playingRing(radius:Dp,reducedMotion:Boolean):Modifier = composed{
 val alpha=ringBreath(reducedMotion||LocalLightsStill.current)
 // Paint, mask filter and stroke are made once per size; each frame only sets the alpha.
 drawWithCache{
  val r=CornerRadius(radius.cornerPx(this,size))
  val w=3.dp.toPx()
  val glow=Paint().apply{style=PaintingStyle.Stroke;strokeWidth=6.dp.toPx()}
  val frame=glow.asFrameworkPaint().apply{maskFilter=BlurMaskFilter(18.dp.toPx()/2,BlurMaskFilter.Blur.NORMAL)}
  val stroke=Stroke(w)
  val inset=androidx.compose.ui.geometry.Offset(w/2,w/2)
  val inner=androidx.compose.ui.geometry.Size(size.width-w,size.height-w)
  val innerR=CornerRadius(r.x-w/2,r.y-w/2)
  onDrawWithContent{
   val a=alpha.value
   frame.color=MygsColors.Ok.copy(alpha=0.4f*a).toArgb()
   // The glow goes behind the cover, whose opaque face hides its inner half: only the outer glow shows.
   drawIntoCanvas{it.drawRoundRect(0f,0f,size.width,size.height,r.x,r.y,glow)}
   drawContent()
   drawRoundRect(MygsColors.Ok,topLeft=inset,size=inner,cornerRadius=innerR,style=stroke,alpha=a)
  }
 }
}
