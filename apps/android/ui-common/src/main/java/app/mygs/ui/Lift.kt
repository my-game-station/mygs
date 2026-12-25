package app.mygs.ui

import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * The focus lift's shadow at full focus: deep, soft and low, a card flying off the page. It
 * starts tight under the card and spreads and drops as the card lifts ([liftShadowSpread], [liftShadowDrop]).
 */
val LIFT_SHADOW_BLUR=44.dp
val LIFT_SHADOW_Y=30.dp
const val LIFT_SHADOW_ALPHA=0.78f
/** The shadow's height over the card's, about its centre: [LIFT_SPREAD_REST] as the lift starts, [LIFT_SPREAD_FULL] at full focus. */
const val LIFT_SPREAD_REST=0.92f
const val LIFT_SPREAD_FULL=1.04f
/**
 * The shadow's width over the card's: narrower than the card and narrowing as it lifts, so it spreads down and not
 * sideways and its blur fades out before the neighbour's near edge (after tvOS).
 */
const val LIFT_SPREAD_X_REST=0.84f
const val LIFT_SPREAD_X_FULL=0.7f
/**
 * The light halo around a focused card (after tvOS): the card's own colour lightened ([glowInk]), else white touched by
 * the accent; plainly visible on the TV yet soft, reaching past the card on every side.
 */
val LIFT_GLOW_BLUR=28.dp
const val LIFT_GLOW_ALPHA=0.5f
const val LIFT_GLOW_SPREAD=1.06f
/**
 * The room a row of lifting cards leaves above and below its cards for their halo and shadow ([liftRoom]): a scrolling
 * row clips to its bounds, and a shadow cut there shows a hard straight edge.
 */
val LIFT_ROOM_ABOVE=40.dp
val LIFT_ROOM_BELOW=112.dp
/** The specular sheen across a focused card's top: white at this alpha fading out by [LIFT_SHEEN_END] of its height. */
const val LIFT_SHEEN_ALPHA=0.14f
const val LIFT_SHEEN_END=0.55f

private fun lerp(a:Float,b:Float,t:Float)=a+(b-a)*t.coerceIn(0f,1f)
fun liftShadowSpread(progress:Float)=lerp(LIFT_SPREAD_REST,LIFT_SPREAD_FULL,progress)
fun liftShadowSpreadX(progress:Float)=lerp(LIFT_SPREAD_X_REST,LIFT_SPREAD_X_FULL,progress)
/** How far a card [width] wide grows past each side when it lifts to [scale]. */
fun liftReach(width:Dp,scale:Float)=width*((scale-1f)/2f)
fun liftShadowDrop(progress:Float,dropPx:Float)=dropPx*progress.coerceIn(0f,1f)
fun liftShadowAlpha(progress:Float)=LIFT_SHADOW_ALPHA*progress.coerceIn(0f,1f)
fun liftGlowSpread(progress:Float)=lerp(1f,LIFT_GLOW_SPREAD,progress)
/** The halo comes in after the lift is under way (squared), so a card passing focus quickly barely flashes. */
fun liftGlowAlpha(progress:Float)=progress.coerceIn(0f,1f).let{LIFT_GLOW_ALPHA*it*it}

/** How far a blur of [blurPx] spreads past its shape: about 3 sigma, with sigma = 0.577 r + 0.5 as Android's blur has it. */
fun shadowPad(blurPx:Float)=kotlin.math.ceil(blurPx*1.8f).toInt()
/**
 * Shadows are blurred at a quarter size and drawn four times as large, filtered: a soft blur loses nothing, and building
 * one (on the main thread, the first time a tile size lifts) costs a sixteenth of the full size's work.
 */
private const val SHADOW_DOWNSCALE=4

/**
 * Pre-blurred lift shadows, one per tile size: drawing one is a single textured quad, where a blur render effect costs
 * the TV's GPU a blur pass every frame. Alpha-only bitmaps, a handful at most (a row's tiles share a size).
 */
private object LiftShadows {
 private data class Key(val w:Int,val h:Int,val radius:Int,val blur:Int)
 private val cache=object:LinkedHashMap<Key,android.graphics.Bitmap>(8,0.75f,true){
  override fun removeEldestEntry(eldest:MutableMap.MutableEntry<Key,android.graphics.Bitmap>?)=size>12
 }
 fun of(w:Int,h:Int,radiusPx:Float,blurPx:Float):android.graphics.Bitmap=synchronized(cache){
  cache.getOrPut(Key(w,h,radiusPx.toInt(),blurPx.toInt())){
   val d=SHADOW_DOWNSCALE.toFloat();val pad=shadowPad(blurPx/d)
   val sw=(w/d).toInt().coerceAtLeast(1);val sh=(h/d).toInt().coerceAtLeast(1)
   val b=android.graphics.Bitmap.createBitmap(sw+2*pad,sh+2*pad,android.graphics.Bitmap.Config.ALPHA_8)
   val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply{
    color=android.graphics.Color.BLACK;maskFilter=android.graphics.BlurMaskFilter(blurPx/d,android.graphics.BlurMaskFilter.Blur.NORMAL)
   }
   android.graphics.Canvas(b).drawRoundRect(pad.toFloat(),pad.toFloat(),pad+sw.toFloat(),pad+sh.toFloat(),radiusPx/d,radiusPx/d,paint)
   b.prepareToDraw();b
  }
 }
}

/**
 * Draws a cached pre-blurred [b] (a card of [w] x [h] blurred at a quarter size) centred on the card, scaled by [spreadX]
 * across and [spread] down and moved down [drop]: one textured quad, no layer.
 */
private fun android.graphics.Canvas.drawLift(b:android.graphics.Bitmap,w:Int,h:Int,spread:Float,drop:Float,paint:android.graphics.Paint,spreadX:Float=spread){
 val save=save()
 translate(w/2f,h/2f+drop);scale(spreadX*SHADOW_DOWNSCALE,spread*SHADOW_DOWNSCALE);translate(-b.width/2f,-b.height/2f)
 drawBitmap(b,0f,0f,paint)
 restoreToCount(save)
}

/**
 * The lift's shadow behind a card with corners of [radius], at [progress] (0 none, 1 full): darker, wider and lower as it
 * lifts. A [narrow] one (a tile in a row) is narrower than the card, so it falls below it and not on its neighbours; panels
 * keep the full width. Drawn from a cached bitmap; nothing is built or drawn while [progress] is 0. [progress] is read in draw only.
 */
fun Modifier.liftShadow(radius:Dp,narrow:Boolean=false,strength:()->Float={1f},progress:()->Float)=drawWithCache{
 val w=size.width.toInt();val h=size.height.toInt();val r=radius.cornerPx(this,size);val blur=LIFT_SHADOW_BLUR.toPx();val y=LIFT_SHADOW_Y.toPx()
 // Built at the first lift, not for every tile drawn at rest.
 var paint:android.graphics.Paint?=null
 var shadow:android.graphics.Bitmap?=null
 onDrawWithContent{
  val v=progress().coerceIn(0f,1f)
  val opacity=if(v>0f)strength() else 0f
  if(opacity>0f&&w>0&&h>0){
   val b=shadow?:LiftShadows.of(w,h,r,blur).also{shadow=it}
   val pt=paint?:android.graphics.Paint(android.graphics.Paint.FILTER_BITMAP_FLAG).apply{color=android.graphics.Color.BLACK}.also{paint=it}
   pt.alpha=(255*liftShadowAlpha(v)*opacity).toInt()
   drawContext.canvas.nativeCanvas.drawLift(b,w,h,liftShadowSpread(v),liftShadowDrop(v,y),pt,if(narrow)liftShadowSpreadX(v) else liftShadowSpread(v))
  }
  drawContent()
 }
}

/** The halo's ink when a card has no colour of its own: white with a touch of the accent. */
val GLOW_INK=androidx.compose.ui.graphics.lerp(Color.White,MygsColors.Accent,0.2f).toArgb()

/**
 * MyGS Launcher: the rest of the flying look on a focused card, at [progress]: a soft light halo behind it (a second
 * cached pre-blurred bitmap) and a static specular sheen across its top. Brush and paint are made once per size; nothing
 * is drawn at rest.
 */
fun Modifier.liftGlow(radius:Dp,ink:Int=GLOW_INK,strength:()->Float={1f},progress:()->Float)=drawWithCache{
 val w=size.width.toInt();val h=size.height.toInt();val r=radius.cornerPx(this,size);val blur=LIFT_GLOW_BLUR.toPx()
 val corner=CornerRadius(r)
 val sheen=androidx.compose.ui.graphics.Brush.verticalGradient(0f to Color.White.copy(alpha=LIFT_SHEEN_ALPHA),LIFT_SHEEN_END to Color.Transparent,endY=size.height)
 var paint:android.graphics.Paint?=null
 var glow:android.graphics.Bitmap?=null
 onDrawWithContent{
  val v=progress().coerceIn(0f,1f)
  val opacity=if(v>0f)strength() else 0f
  if(opacity>0f&&w>0&&h>0){
   val b=glow?:LiftShadows.of(w,h,r,blur).also{glow=it}
   val pt=paint?:android.graphics.Paint(android.graphics.Paint.FILTER_BITMAP_FLAG).also{paint=it}
   pt.color=ink;pt.alpha=(255*liftGlowAlpha(v)*opacity).toInt()
   drawContext.canvas.nativeCanvas.drawLift(b,w,h,liftGlowSpread(v),0f,pt)
  }
  drawContent()
  if(opacity>0f)drawRoundRect(sheen,cornerRadius=corner,alpha=v*opacity)
 }
}

/**
 * A card's halo colour from its picture: the average of its opaque pixels made vivid (brightest channel to full) and
 * lightened, so the halo reads as the card's own light; null for a grey or empty picture (the soft white halo then).
 */
fun glowInk(pixels:IntArray):Int?{
 var r=0L;var g=0L;var b=0L;var n=0
 for(p in pixels){if((p ushr 24)<128)continue;r+=p shr 16 and 255;g+=p shr 8 and 255;b+=p and 255;n++}
 if(n==0)return null
 val c=intArrayOf((r/n).toInt(),(g/n).toInt(),(b/n).toInt())
 val hi=c.max();if(hi-c.min()<GLOW_MIN_CHROMA)return null
 fun ch(v:Int)=(v*255/hi).let{it+((255-it)*GLOW_LIGHTEN).toInt()}
 return (0xFF shl 24) or (ch(c[0]) shl 16) or (ch(c[1]) shl 8) or ch(c[2])
}
/** Below this spread between its channels a picture's average is grey: its halo stays white. */
const val GLOW_MIN_CHROMA=32
const val GLOW_LIGHTEN=0.4f
