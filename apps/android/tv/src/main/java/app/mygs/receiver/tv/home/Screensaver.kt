package app.mygs.receiver.tv

import android.service.dreams.DreamService
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.setViewTreeLifecycleOwner
import androidx.savedstate.SavedStateRegistryController
import androidx.savedstate.SavedStateRegistryOwner
import androidx.savedstate.setViewTreeSavedStateRegistryOwner
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.LauncherSettings
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.io.File
import app.mygs.ui.HomeGradient
import app.mygs.ui.R

/** The screensaver's stages: the games' art, the same dimmed, then black with only the clock. */
enum class DreamStage{SLIDESHOW,DIMMED,ALWAYS_ON}
/** MyGS decides the timings: dimmed after 5 minutes, black after 15. */
const val DIM_AFTER_MS=5*60_000L
const val BLACK_AFTER_MS=15*60_000L
// The clock's glow: darkest at the middle, eased out, fully transparent at the oval's edge.
internal val GLOW_STOPS=arrayOf(0f to Color.Black.copy(alpha=0.35f),0.45f to Color.Black.copy(alpha=0.2f),0.75f to Color.Black.copy(alpha=0.06f),1f to Color.Transparent)
// Glow oval radii: wide enough that the clock's corners sit inside the darker part.
internal fun glowRadii(w:Float,h:Float)=Pair(w*0.85f,h*1.1f)
fun dreamStage(elapsed:Long)=when{elapsed<DIM_AFTER_MS->DreamStage.SLIDESHOW;elapsed<BLACK_AFTER_MS->DreamStage.DIMMED;else->DreamStage.ALWAYS_ON}

/** Before the black stage the clock shifts a few dp each minute against burn-in: -8, -4, 0, 4, 8, then again. */
fun driftDp(elapsed:Long)=((elapsed/60_000)%5-2).toInt()*4

/**
 * OLED mode: where along [span] px a thing [size] px wide is after [elapsed] ms at [speed] px/s, going to and fro
 * between the edges like the old DVD logo.
 */
fun bounce(elapsed:Long,speed:Float,span:Int,size:Int):Int{
 val room=(span-size).coerceAtLeast(0);if(room==0)return 0
 val p=((elapsed/1000f*speed)%(2*room)).toInt()
 return if(p<=room)p else 2*room-p
}

/**
 * The games' background art already cached on this TV, the screensaver's pictures: one
 * per game, the full-size background over the host's smaller backdrop copy.
 */
fun cachedBackgrounds(art:File):List<File> =art.listFiles()?.flatMap{it.listFiles()?.toList().orEmpty()}.orEmpty()
 .filter{it.isFile&&(it.name.endsWith("-background")||it.name.endsWith("-backdrop"))}
 .groupBy{File(it.parentFile,it.name.substringBeforeLast('-')).path}.map{(_,l)->l.firstOrNull{it.name.endsWith("-background")}?:l.first()}
 .sortedBy{it.path}

private const val OLED_SPEED=18f
/** The screensaver clock's display size: read across a room, the one size above the type scale. */
private val DREAM_TIME=TextStyle(fontSize=96.sp,fontWeight=FontWeight.Light)

/** MyGS Launcher's screensaver. Any button wakes the TV back to where it was (Android ends the dream). */
class MygsDream:DreamService(),LifecycleOwner,SavedStateRegistryOwner{
 private val registry=LifecycleRegistry(this)
 private val saved=SavedStateRegistryController.create(this)
 override val lifecycle:Lifecycle get()=registry
 override val savedStateRegistry get()=saved.savedStateRegistry
 override fun onCreate(){super.onCreate();saved.performRestore(null);registry.currentState=Lifecycle.State.CREATED}
 override fun onAttachedToWindow(){
  super.onAttachedToWindow()
  isInteractive=false;isFullscreen=true;isScreenBright=true
  val launcher=ClientSettings(this,tv=true).launcher
  val art=File(cacheDir,"art")
  // Turn off after works only while MyGS Launcher is a device admin; the row says Off otherwise.
  val turnOff=if(Standby.active(this))LauncherSettings.turnOffMs(launcher.turnOffAfter) else 0L
  window.decorView.setViewTreeLifecycleOwner(this);window.decorView.setViewTreeSavedStateRegistryOwner(this)
  setContentView(ComposeView(this).apply{setContent{DreamScreen(launcher,art,turnOff){Standby.lock(this@MygsDream)}}})
 }
 override fun onDreamingStarted(){super.onDreamingStarted();registry.currentState=Lifecycle.State.RESUMED}
 override fun onDreamingStopped(){registry.currentState=Lifecycle.State.CREATED;super.onDreamingStopped()}
 override fun onDestroy(){registry.currentState=Lifecycle.State.DESTROYED;super.onDestroy()}
}

@Composable
internal fun DreamScreen(l:LauncherSettings,art:File,turnOffMs:Long,since:Long=android.os.SystemClock.uptimeMillis(),turnOff:()->Unit){
 val oled=l.oledMode
 val context=androidx.compose.ui.platform.LocalContext.current
 val start=remember{since}
 var elapsed by remember{mutableLongStateOf(0L)}
 LaunchedEffect(Unit){while(true){elapsed=android.os.SystemClock.uptimeMillis()-start;delay(1000)}}
 val stage=dreamStage(elapsed)
 // OLED's moving clock: its own 50 ms tick, read only where the clock is placed, so it re-places one node and recomposes nothing.
 val bouncing=oled&&stage==DreamStage.ALWAYS_ON
 val frame=remember{mutableLongStateOf(0L)}
 LaunchedEffect(bouncing){while(bouncing){frame.longValue=android.os.SystemClock.uptimeMillis()-start;delay(50)}}
 val left=turnOffIn(elapsed,turnOffMs)
 LaunchedEffect(left==0){if(left==0)turnOff()}
 // The games' cached background art, shuffled once per pass; with none, Home's own background.
 val slides by produceState<List<File>?>(null){value=withContext(Dispatchers.IO){cachedBackgrounds(art)}}
 val seed=remember{System.nanoTime()}
 val at=slideAt(elapsed,slides?.size?:0,seed)
 val px=rememberSlideWidth()
 val image by produceState<ImageBitmap?>(null,at,stage==DreamStage.ALWAYS_ON,slides){
  val list=slides
  value=when{
   stage==DreamStage.ALWAYS_ON||list==null->null
   else->list.getOrNull(at)?.let{f->withContext(Dispatchers.IO){decodeArt(f,px)}}?:withContext(Dispatchers.Default){HomeGradient.get(context)}
  }
 }
 val dim by animateFloatAsState(when(stage){DreamStage.SLIDESHOW->0.25f;DreamStage.DIMMED->0.7f;DreamStage.ALWAYS_ON->1f},tween(2000),label="dim")
 BoxWithConstraints(Modifier.fillMaxSize().background(Color.Black)){
  Crossfade(image,animationSpec=tween(1500),label="slide"){img->
   if(img!=null)Image(img,null,Modifier.fillMaxSize(),contentScale=ContentScale.Crop)
  }
  Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha=dim)))
  var size by remember{mutableStateOf(IntSize.Zero)}
  val density=LocalDensity.current
  val w=constraints.maxWidth;val h=constraints.maxHeight
  val drift=with(density){driftDp(elapsed).dp.roundToPx()}
  DreamClock(l.showDate,stage==DreamStage.ALWAYS_ON,left,Modifier.offset{
   if(bouncing){val t=frame.longValue;IntOffset(bounce(t,OLED_SPEED,w,size.width),bounce(t,OLED_SPEED*0.7f,h,size.height))}
   else IntOffset((w-size.width)/2+drift,(h-size.height)/2+drift)
  }.onSizeChanged{size=it})
 }
}

@Composable
private fun DreamClock(showDate:Boolean,black:Boolean,turnOffIn:Int?,modifier:Modifier){
 val ink=if(black)Color(0xFF9A9A9A) else Color.White
 // Over bright art: a soft shadow on the text and a gentle dark glow behind the clock; neither on black.
 val lift=if(black)null else TextLift
 val now by produceState(System.currentTimeMillis()){while(true){value=System.currentTimeMillis();delay(1000)}}
 val context=androidx.compose.ui.platform.LocalContext.current
 val time=remember(now/60_000){android.text.format.DateFormat.getTimeFormat(context).format(java.util.Date(now))}
 val date=remember(now/60_000){java.text.SimpleDateFormat("EEEE, d MMMM",java.util.Locale.getDefault()).format(java.util.Date(now))}
 val notices=AndroidNotices.items.value+AndroidNotices.lastHost
 val needs=notices.count{it.needsYou}
 Column(modifier.then(if(black)Modifier else Modifier.drawBehind{
   // An oval drawn exactly to the gradient's radius: it reaches transparent at its own edge, so no rectangle ever cuts it.
   val (rx,ry)=glowRadii(size.width,size.height)
   scale(1f,ry/rx,center){drawCircle(Brush.radialGradient(*GLOW_STOPS,center=center,radius=rx),rx,center)}
  }),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(6.dp)){
  BasicText(time,style=DREAM_TIME.copy(color=ink,shadow=lift))
  if(showDate)BasicText(date,style=Tv.ItemTitle.copy(fontWeight=FontWeight.Normal,color=ink.copy(alpha=0.8f),shadow=lift))
  // Small badges: everything under the bell, and the items waiting on the owner.
  if(notices.isNotEmpty())Row(horizontalArrangement=Arrangement.spacedBy(8.dp),verticalAlignment=Alignment.CenterVertically){
   Image(painterResource(R.drawable.ic_bell_ring),null,Modifier.size(18.dp),colorFilter=ColorFilter.tint(ink.copy(alpha=0.8f)))
   BasicText(notices.size.toString(),style=Tv.ScreenTitle.copy(fontWeight=FontWeight.Normal,color=ink.copy(alpha=0.8f),shadow=lift))
   if(needs>0)BasicText("· $needs waiting",style=Tv.ScreenTitle.copy(fontWeight=FontWeight.Normal,color=if(black)ink else Tv.Accent))
  }
  if(turnOffIn!=null)BasicText("Turning off in $turnOffIn",style=Tv.ItemTitle.copy(color=ink,shadow=lift))
 }
}
