package app.mygs.ui

import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap

/**
 * One box blur pass across and one down, in place, over opaque ARGB [px] ([w] by [h]), each pixel the mean of the
 * [r] around it, rounded (edges repeat). Small and fast: it runs once, on a snapshot a few hundred pixels wide. [tmp]
 * (as large as [px]) can be passed in so repeated blurs share it.
 */
fun boxBlur(px:IntArray,w:Int,h:Int,r:Int,tmp:IntArray=IntArray(px.size)){
 blurPass(px,tmp,w,h,w,1,r)
 blurPass(tmp,px,h,w,1,w,r)
}

/** One pass along [lines] lines of [len] pixels, pixel i of line l at l*[lineStep]+i*[step]: plain ints, no lambda, so nothing is boxed per pixel. */
private fun blurPass(src:IntArray,dst:IntArray,len:Int,lines:Int,lineStep:Int,step:Int,r:Int){
 val n=2*r+1;val half=n/2;val last=len-1
 for(line in 0 until lines){
  val base=line*lineStep
  var rs=0;var gs=0;var bs=0
  for(k in -r..r){val p=src[base+k.coerceIn(0,last)*step];rs+=p shr 16 and 255;gs+=p shr 8 and 255;bs+=p and 255}
  for(i in 0 until len){
   dst[base+i*step]=(0xFF shl 24) or (((rs+half)/n) shl 16) or (((gs+half)/n) shl 8) or ((bs+half)/n)
   val out=src[base+(i-r).coerceIn(0,last)*step];val inn=src[base+(i+r+1).coerceIn(0,last)*step]
   rs+=(inn shr 16 and 255)-(out shr 16 and 255);gs+=(inn shr 8 and 255)-(out shr 8 and 255);bs+=(inn and 255)-(out and 255)
  }
 }
}

/** Lays [dim] (ARGB, its alpha the strength) over opaque [px] in place, rounded; a dim with no alpha changes nothing. */
fun dimOver(px:IntArray,dim:Int){
 val a=dim ushr 24;if(a==0)return
 val k=255-a;val r=(dim shr 16 and 255)*a;val g=(dim shr 8 and 255)*a;val b=(dim and 255)*a
 for(i in px.indices){val p=px[i]
  px[i]=(0xFF shl 24) or (((p shr 16 and 255)*k+r+127)/255 shl 16) or (((p shr 8 and 255)*k+g+127)/255 shl 8) or (((p and 255)*k+b+127)/255)
 }
}

/**
 * The frosted screen behind side panels and the notifications.
 * Android 11 has no live blur, so when a panel opens the window is copied once
 * (PixelCopy), straight into a small ARGB_8888 bitmap (it scales to fit, so no full-size copy on a 2 GB TV), and blurred:
 * what is behind holds still while it shows. The copy is a quarter of 1080p wide: an eighth stretched 8 times showed bands.
 */
class Frost(private val window:android.view.Window,private val strength:()->Float={1f}){
 /**
  * The blurred copy, or null when the copy fails. [copied] runs once the window is copied, before the blur: what is
  * drawn from then on is not in the copy. A [dim] (ARGB with alpha) is laid over it once here, so the screen it covers
  * draws it in one pass, not the copy and a dim over it every frame.
  */
 suspend fun snapshot(dim:Int=0,copied:(()->Unit)?=null):ImageBitmap?=runCatching{
  if(strength()<=0f)return@runCatching null
  val view=window.decorView
  val w=FROST_W;val h=(view.height.coerceAtLeast(1)*FROST_W/view.width.coerceAtLeast(1)).coerceAtLeast(1)
  val small=android.graphics.Bitmap.createBitmap(w,h,android.graphics.Bitmap.Config.ARGB_8888)
  // Asked off the main thread: on Android 11 the request copies synchronously on the calling thread, after the
  // RenderThread's frame (round 11 on the TV: the main thread slept 20 ms in it). The answer still comes on main.
  val ok=kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default){kotlinx.coroutines.suspendCancellableCoroutine<Boolean>{c->
   android.view.PixelCopy.request(window,small,{r->if(c.isActive)c.resume(r==android.view.PixelCopy.SUCCESS){}},android.os.Handler(android.os.Looper.getMainLooper()))
  }}
  if(!ok){small.recycle();return@runCatching null}
  copied?.invoke()
  kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default){
   val px=IntArray(w*h).also{small.getPixels(it,0,w,0,0,w,h)}
   small.recycle()
   val tmp=IntArray(px.size)
   repeat(FROST_PASSES){boxBlur(px,w,h,FROST_R,tmp)}
   dimOver(px,dim)
   // Opaque, so the render thread draws it without blending what lies under it.
   android.graphics.Bitmap.createBitmap(px,w,h,android.graphics.Bitmap.Config.ARGB_8888).also{it.setHasAlpha(false);it.prepareToDraw()}.asImageBitmap()
  }
 // A closed layer cancels its copy: that stays a cancellation, not "no frost".
 }.getOrElse{if(it is kotlinx.coroutines.CancellationException)throw it;null}
}
const val FROST_W=480
/** The blur radius at [FROST_W]: the same blur on screen as 3 at 240 wide. */
const val FROST_R=6
const val FROST_PASSES=3
/** The dim used without a blur. */
const val LAYER_DIM=0.72f
/** The dimming over the frosted screen (side panels, menus, the notifications): lighter than the flat dim ([LAYER_DIM]), the blur already quiets it. */
const val FROST_DIM=0.5f
val LocalFrost=staticCompositionLocalOf<Frost?>{null}
