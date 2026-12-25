package app.mygs.ui

import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap

/**
 * One soft colour field of Home's background: its centre ([x], [y], fractions of the screen), its reach [r] (a fraction
 * of the screen's long side), its colour and how strongly it shows at its centre.
 */
data class GradientBlob(val x:Float,val y:Float,val r:Float,val color:Int,val strength:Float)

/** The ground under the fields: a near black night blue. */
const val HOME_GROUND=0xFF060818.toInt()
/**
 * Home's fixed background: a few large blurred colour fields in the tvOS manner, for games.
 * Each is dark enough that white text keeps 4:1 contrast over it at full strength.
 */
val HOME_BLOBS=listOf(
 GradientBlob(0.12f,0.18f,0.62f,0xFF1D3C9E.toInt(),0.9f), // deep blue, top left
 GradientBlob(0.82f,0.10f,0.52f,0xFF5E2CA8.toInt(),0.8f), // violet, top right
 GradientBlob(0.22f,1.00f,0.58f,0xFF0A6F7E.toInt(),0.75f), // teal, bottom left
 GradientBlob(0.95f,0.90f,0.48f,0xFF9C2A66.toInt(),0.6f), // warm magenta, bottom right
 GradientBlob(0.55f,0.52f,0.40f,0xFF27226A.toInt(),0.5f), // indigo, the middle, so no hole between them
)
/** A field's alpha from its centre (0) to its edge (1): about a Gaussian, so it reads as blurred, never as a disc. */
val BLOB_FALLOFF=floatArrayOf(1f,0.8f,0.45f,0.16f,0f)
val BLOB_STOPS=floatArrayOf(0f,0.25f,0.5f,0.75f,1f)

/** The grain tile's side in px, and the most alpha a grain takes: enough to break 8-bit bands, too fine to see as noise. */
const val GRAIN_SIZE=64
const val GRAIN_ALPHA=7
/** A [GRAIN_SIZE] square of fine frost grain, the same every time: each pixel a faint white or black dot. */
fun grainPixels(seed:Int=7):IntArray{
 val rnd=java.util.Random(seed.toLong())
 return IntArray(GRAIN_SIZE*GRAIN_SIZE){val a=rnd.nextInt(GRAIN_ALPHA+1);(a shl 24) or (if(rnd.nextBoolean())0xFFFFFF else 0)}
}
/** The background is drawn no wider than this: it has no detail to lose, and a 4K UI would take 33 MB. */
const val GRADIENT_MAX_W=1920

// Change the leading version when the field rendering or the cache format changes.
private val gradientVersion=listOf(1,HOME_GROUND,HOME_BLOBS.hashCode(),BLOB_FALLOFF.contentHashCode(),BLOB_STOPS.contentHashCode()).hashCode()

private fun renderFields(w:Int,h:Int):android.graphics.Bitmap{
 val bmp=android.graphics.Bitmap.createBitmap(w,h,android.graphics.Bitmap.Config.ARGB_8888)
 val canvas=android.graphics.Canvas(bmp)
 canvas.drawColor(HOME_GROUND)
 val paint=android.graphics.Paint(android.graphics.Paint.DITHER_FLAG)
 val long=maxOf(w,h).toFloat()
 for(b in HOME_BLOBS){
  val rgb=b.color and 0xFFFFFF
  val colors=IntArray(BLOB_FALLOFF.size){i->((BLOB_FALLOFF[i]*b.strength*255).toInt() shl 24) or rgb}
  paint.shader=android.graphics.RadialGradient(b.x*w,b.y*h,b.r*long,colors,BLOB_STOPS,android.graphics.Shader.TileMode.CLAMP)
  canvas.drawRect(0f,0f,w.toFloat(),h.toFloat(),paint)
 }
 return bmp
}

/** Bilinear colour fields, with the original fine grain applied at output resolution. */
private fun renderHomeGradient(w:Int,h:Int,cache:java.io.File):android.graphics.Bitmap{
 val sw=(w+3)/4;val sh=(h+3)/4
 val kept=readGradient(cache,gradientVersion,sw,sh)
 val fields=if(kept!=null)android.graphics.Bitmap.createBitmap(kept,sw,sh,android.graphics.Bitmap.Config.ARGB_8888)
 else renderFields(sw,sh).also{image->
  val pixels=IntArray(sw*sh)
  image.getPixels(pixels,0,sw,0,0,sw,sh)
  try{writeGradient(cache,gradientVersion,sw,sh,pixels)}catch(_:java.io.IOException){
   // A full or unavailable cache does not prevent displaying Home.
  }
 }
 val bmp=android.graphics.Bitmap.createBitmap(w,h,android.graphics.Bitmap.Config.ARGB_8888)
 val canvas=android.graphics.Canvas(bmp)
 val paint=android.graphics.Paint(android.graphics.Paint.FILTER_BITMAP_FLAG or android.graphics.Paint.DITHER_FLAG)
 canvas.drawBitmap(fields,null,android.graphics.Rect(0,0,w,h),paint)
 fields.recycle()
 paint.isFilterBitmap=false
 val tile=android.graphics.Bitmap.createBitmap(grainPixels(),GRAIN_SIZE,GRAIN_SIZE,android.graphics.Bitmap.Config.ARGB_8888)
 paint.shader=android.graphics.BitmapShader(tile,android.graphics.Shader.TileMode.REPEAT,android.graphics.Shader.TileMode.REPEAT)
 canvas.drawRect(0f,0f,w.toFloat(),h.toFloat(),paint)
 tile.recycle()
 // Opaque: FadingBackdrop then draws no extra ground rect under it on each redraw of the cached layer (a fade).
 bmp.setHasAlpha(false)
 if(android.os.Build.VERSION.SDK_INT<28)return bmp
 return (bmp.copy(android.graphics.Bitmap.Config.HARDWARE,false)?:return bmp).also{bmp.recycle()}
}

/** The one copy of Home's background in this process, shared by Home, Settings and the screensaver. */
object HomeGradient{
 @Volatile var made:ImageBitmap?=null;private set
 /** Drawn on first use at the screen's size ([GRADIENT_MAX_W] at most), then kept; drawn once when Home and the screensaver ask together. */
 @Synchronized fun get(context:android.content.Context):ImageBitmap{
  val m=context.resources.displayMetrics
  val long=maxOf(m.widthPixels,m.heightPixels).coerceAtLeast(1);val short=minOf(m.widthPixels,m.heightPixels).coerceAtLeast(1)
  val w=minOf(long,GRADIENT_MAX_W);val h=(short.toLong()*w/long).toInt().coerceAtLeast(1)
  made?.takeIf{it.width==w&&it.height==h}?.let{return it}
  return renderHomeGradient(w,h,java.io.File(context.cacheDir,"home-gradient.gz")).asImageBitmap().also{made=it}
 }
}

/** Home's background, drawn once off the main thread; the kept copy at once when there is one. */
@androidx.compose.runtime.Composable
fun rememberHomeGradient():ImageBitmap?{
 val context=androidx.compose.ui.platform.LocalContext.current
 return androidx.compose.runtime.produceState(HomeGradient.made){
  value=kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO){HomeGradient.get(context)}
 }.value
}
