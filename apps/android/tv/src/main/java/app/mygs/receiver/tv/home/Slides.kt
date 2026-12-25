package app.mygs.receiver.tv

import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap

/** How long one screensaver picture shows. */
const val SLIDE_MS=20_000L
/**
 * Pass [pass]'s order of [count] slides, shuffled from [seed]: the same for the whole pass, every
 * slide once, and never starting with the slide the pass before ended on. Two slides simply alternate.
 */
fun slideOrder(count:Int,pass:Long,seed:Long):IntArray{
 if(count<=2)return IntArray(count){it}
 fun shuffled(p:Long)=IntArray(count){it}.apply{shuffle(kotlin.random.Random(seed+p))}
 val order=shuffled(pass)
 // Only the first two swap, so the pass before ends on its own shuffle's last.
 if(pass>0){val last=shuffled(pass-1).last();if(order[0]==last){order[0]=order[1];order[1]=last}}
 return order
}
/** The slide shown [elapsed] ms after the screensaver started, of [count] shuffled with [seed]; -1 with none. */
fun slideAt(elapsed:Long,count:Int,seed:Long):Int{
 if(count<=0)return -1
 val n=elapsed/SLIDE_MS
 return slideOrder(count,n/count,seed)[(n%count).toInt()]
}

/** The widest a slide is decoded on a TV with less than [ROOMY_RAM]. */
const val SLIDE_PX_SMALL=1920
const val SLIDE_PX_MAX=3840
const val ROOMY_RAM=3L shl 30
/**
 * How wide slides are decoded: the app's own surface, [ui] px wide, capped by the TV's memory [totalMem]. A 4K panel
 * under a 1080p UI gains nothing from more: the app draws into a 1080p surface the panel scales.
 */
fun slideWidth(ui:Int,totalMem:Long)=ui.coerceAtMost(if(totalMem>=ROOMY_RAM)SLIDE_PX_MAX else SLIDE_PX_SMALL)
/**
 * The size a [w] x [h] picture is decoded at for a screen [width] px wide: never larger than it is, and never more than
 * a 16:9 screen's pixels.
 */
fun slideSize(w:Int,h:Int,width:Int):Pair<Int,Int>{
 var s=minOf(1.0,width.toDouble()/w)
 val screen=width.toDouble()*width*9/16
 if(w*s*h*s>screen)s=kotlin.math.sqrt(screen/(w.toDouble()*h))
 return maxOf(1,(w*s).toInt()) to maxOf(1,(h*s).toInt())
}

/** The width slides are decoded at on this TV ([slideWidth]). */
@androidx.compose.runtime.Composable
fun rememberSlideWidth():Int{
 val c=androidx.compose.ui.platform.LocalContext.current
 return androidx.compose.runtime.remember{
  val mem=android.app.ActivityManager.MemoryInfo().also{c.getSystemService(android.app.ActivityManager::class.java).getMemoryInfo(it)}.totalMem
  slideWidth(c.resources.displayMetrics.let{maxOf(it.widthPixels,it.heightPixels)},mem)
 }
}

/**
 * A cached game background [file] decoded for a screen [width] px wide ([slideSize]) into a hardware bitmap, which takes
 * no heap: from Android 9 at exactly that size; before, or when that fails, at a power-of-two step. Off the main thread
 * by the caller; null when it cannot be read.
 */
fun decodeArt(file:java.io.File,width:Int):ImageBitmap?=runCatching{decodeArtOrNull(file,width)}.getOrNull()
private fun decodeArtOrNull(file:java.io.File,width:Int):ImageBitmap?{
 if(android.os.Build.VERSION.SDK_INT>=28)runCatching{
  return android.graphics.ImageDecoder.decodeBitmap(android.graphics.ImageDecoder.createSource(file)){d,info,_->
   val (w,h)=slideSize(info.size.width,info.size.height,width)
   if(w!=info.size.width)d.setTargetSize(w,h)
   d.allocator=android.graphics.ImageDecoder.ALLOCATOR_HARDWARE
  }.asImageBitmap()
 }
 val bounds=android.graphics.BitmapFactory.Options().apply{inJustDecodeBounds=true}
 android.graphics.BitmapFactory.decodeFile(file.path,bounds)
 if(bounds.outWidth<=0)return null
 return android.graphics.BitmapFactory.decodeFile(file.path,android.graphics.BitmapFactory.Options().apply{
  inSampleSize=sampleFor(bounds.outWidth,width,bounds.outHeight);inPreferredConfig=android.graphics.Bitmap.Config.HARDWARE})?.asImageBitmap()
}
/**
 * The power of two that shrinks a picture [src] px wide closest to, and not under, [width]; then, for one [srcH] px
 * tall, more until it holds no more than [width] squared pixels.
 */
fun sampleFor(src:Int,width:Int,srcH:Int=0):Int{
 var sample=1;while(src/(sample*2)>=width)sample*=2
 while((src/sample).toLong()*(srcH/sample)>width.toLong()*width)sample*=2
 return sample
}
