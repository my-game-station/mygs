package app.mygs.receiver.tv

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.util.LruCache
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.core.graphics.drawable.toBitmap
import java.io.File
import app.mygs.ui.glowInk

internal class BannerArt(val image:ImageBitmap,val banner:Boolean,val tint:Int?,val glow:Int?)

private fun bannerStamp(app:HomeApp)="${app.pkg}@${app.version}@${app.updated}@${app.bannerRevision}"
internal fun bannerKey(app:HomeApp,density:Int,px:Int)="${bannerStamp(app)}@${density}@${px}$KIND"
/** Changes with the way tiles are drawn, so older files are drawn again. */
private const val KIND="-2.png"
private fun String.bannerStamp()=substringBeforeLast('@').substringBeforeLast('@')

internal fun pruneBannerFiles(dir:File,apps:List<HomeApp>){
 val kept=apps.mapTo(HashSet(),::bannerStamp)
 dir.listFiles()?.forEach{if(!it.name.endsWith(KIND)||it.name.bannerStamp() !in kept)it.delete()}
}

/**
 * How many times larger than its tile a picture of [own] pixels is drawn first. Shrinking to less than half in one step skips
 * pixels, which leaves jagged edges; from here it is halved until it fits.
 */
internal fun drawnTimes(own:Int,tile:Int):Int{var k=1;while(k<8&&own>=tile*k*2)k*=2;return k}

/** Tile-sized art stays in private cache storage; only a small window of decoded images stays in memory. */
internal class AppBanners(directory:()->File,private val installed:InstalledApps){
 private val dir by lazy(directory)
 private val memory=object:LruCache<String,BannerArt>(8*1024*1024){
  override fun sizeOf(key:String,value:BannerArt)=value.image.width*value.image.height*4
 }
 private var kept:Set<String>?=null

 fun peek(key:String)=memory.get(key)

 @Synchronized fun keep(apps:List<HomeApp>){
  val stamps=apps.mapTo(HashSet(),::bannerStamp)
  kept=stamps
  memory.snapshot().keys.forEach{if(it.bannerStamp() !in stamps)memory.remove(it)}
  pruneBannerFiles(dir,apps)
 }

 /** The cold reveal only reads existing files; a missing or damaged entry is filled after Home shows. */
 @Synchronized fun load(app:HomeApp,density:Int,px:Int,diskOnly:Boolean=false):BannerArt?{
  val key=bannerKey(app,density,px)
  memory.get(key)?.let{return it}
  if(kept?.contains(bannerStamp(app))==false)return null
  val file=dir.resolve(key)
  val disk=if(app.version!=null&&file.isFile)runCatching{BitmapFactory.decodeFile(file.path)}.getOrNull() else null
  val bitmap=disk?:if(diskOnly)return null else rasterize(app.pkg,px)?:return null
  val wide=bitmap.width>bitmap.height
  val pixels=IntArray(bitmap.width*bitmap.height)
  bitmap.getPixels(pixels,0,bitmap.width,0,0,bitmap.width,bitmap.height)
  if(disk==null&&app.version!=null)write(file,bitmap)
  return BannerArt(bitmap.asImageBitmap(),wide,if(wide)null else iconTint(pixels),glowInk(pixels)).also{memory.put(key,it)}
 }

 private fun rasterize(pkg:String,px:Int):Bitmap?=runCatching{
  val drawable=installed.banner(pkg)?:return null
  val wide=drawable.intrinsicWidth>drawable.intrinsicHeight*1.3f
  val w=if(wide)px else (px/3).coerceAtLeast(1)
  val h=if(wide)(px*9/16).coerceAtLeast(1) else w
  var k=drawnTimes(drawable.intrinsicWidth,w)
  var bitmap=drawable.toBitmap(w*k,h*k,Bitmap.Config.ARGB_8888)
  while(k>1){k/=2;bitmap=Bitmap.createScaledBitmap(bitmap,w*k,h*k,true)}
  bitmap
 }.getOrNull()

 private fun write(file:File,bitmap:Bitmap){
  runCatching{
   dir.mkdirs()
   val tmp=File.createTempFile("banner-",".tmp",dir)
   try{if(tmp.outputStream().use{bitmap.compress(Bitmap.CompressFormat.PNG,100,it)})tmp.renameTo(file)}
   finally{tmp.delete()}
  }
 }
}
