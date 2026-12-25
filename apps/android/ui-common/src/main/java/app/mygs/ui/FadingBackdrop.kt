package app.mygs.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationSpec
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * A full-screen picture at [alpha] over [ground] with [scrim] on top. MyGS TV and the phone draw the crossfade
 * directly, so a change during a fade continues from the current picture alphas. At most [FADE_LAYERS] are drawn.
 */
@Composable
fun FadingBackdrop(image:ImageBitmap?,alpha:Float,spec:AnimationSpec<Float>,ground:Color=Color.Transparent,scrim:DrawScope.()->Unit){
 val layers=remember{mutableStateListOf<BackdropLayer>().apply{image?.let{add(BackdropLayer(it,Animatable(1f)))}}}
 LaunchedEffect(image){
  val incoming=image?.let{i->layers.firstOrNull{it.image===i}?:BackdropLayer(i,Animatable(0f))}
  val next=fadeLayers(layers,incoming){it.fade.value<=0f}
  layers.clear();layers.addAll(next)
  coroutineScope{for(l in next)launch{l.fade.animateTo(if(l===incoming)1f else 0f,spec)}}
  layers.retainAll{it===incoming}
 }
 Spacer(Modifier.fillMaxSize().drawBehind{
  if(ground.alpha>0f)drawRect(ground)
  for(l in layers)drawCropped(l.image,alpha*l.fade.value,ground)
  scrim()
 })
}

/** Replaces the picture in one draw. Only the whole layer blends into the screen beneath it. */
@Composable
fun CachedBackdrop(image:ImageBitmap?,alpha:Float,ground:Color,layerAlpha:()->Float,scrim:DrawScope.()->Unit){
 Spacer(Modifier.fillMaxSize().graphicsLayer{
  this.alpha=layerAlpha();compositingStrategy=CompositingStrategy.Offscreen
 }.drawBehind{
  drawRect(ground)
  image?.let{drawCropped(it,alpha,ground)}
  scrim()
 })
}

private class BackdropLayer(val image:ImageBitmap,val fade:Animatable<Float,AnimationVector1D>)

/**
 * The pictures to draw, bottom first, once [incoming] becomes the one on top: it moves (or is added) last, the others
 * keep fading out from where they are, fully faded ones drop, and beyond [max] the oldest (faintest) drop.
 */
internal fun <T> fadeLayers(layers:List<T>,incoming:T?,max:Int=FADE_LAYERS,faded:(T)->Boolean):List<T> {
 val rest=layers.filter{it!==incoming&&!faded(it)}
 return rest.takeLast(if(incoming==null)max else max-1)+listOfNotNull(incoming)
}

/** The most pictures drawn at once: the one coming in over the one going out. */
internal const val FADE_LAYERS=2

/**
 * A picture with see-through parts (a card on a clear margin) lies on [ground] at its own fade, so the picture fading
 * out never shows through its margins as a framed rectangle.
 */
private fun DrawScope.drawCropped(image:ImageBitmap,alpha:Float,ground:Color){
 if(alpha<=0f)return
 if(image.hasAlpha&&ground.alpha>0f)drawRect(ground,alpha=alpha)
 val (offset,size)=cropSource(image.width,image.height,size.width,size.height)
 drawImage(image,offset,size,dstSize=IntSize(this.size.width.roundToInt(),this.size.height.roundToInt()),alpha=alpha,filterQuality=FilterQuality.Low)
}

/** The part of a [w] x [h] picture that fills a [dstW] x [dstH] box when scaled to cover it and centred (ContentScale.Crop). */
internal fun cropSource(w:Int,h:Int,dstW:Float,dstH:Float):Pair<IntOffset,IntSize> {
 if(w<=0||h<=0||dstW<=0f||dstH<=0f)return IntOffset.Zero to IntSize(max(w,0),max(h,0))
 val scale=max(dstW/w,dstH/h)
 val sw=(dstW/scale).roundToInt().coerceIn(1,w);val sh=(dstH/scale).roundToInt().coerceIn(1,h)
 return IntOffset((w-sw)/2,(h-sh)/2) to IntSize(sw,sh)
}
