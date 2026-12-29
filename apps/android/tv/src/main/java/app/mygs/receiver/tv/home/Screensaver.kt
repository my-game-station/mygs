package app.mygs.receiver.tv

import android.service.dreams.DreamService
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.LinearEasing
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
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.drawscope.scale
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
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
/** MyGS decides the timings: dimmed after 5 minutes, black after 10, faded to in the last 5 seconds before. */
const val DIM_AFTER_MS=5*60_000L
const val BLACK_AFTER_MS=10*60_000L
const val FADE_MS=5_000L
// The clock's glow: darkest at the middle, eased out, fully transparent at the oval's edge.
internal val GLOW_STOPS=arrayOf(0f to Color.Black.copy(alpha=0.35f),0.45f to Color.Black.copy(alpha=0.2f),0.75f to Color.Black.copy(alpha=0.06f),1f to Color.Transparent)
// Glow oval radii: wide enough that the clock's corners sit inside the darker part.
internal fun glowRadii(w:Float,h:Float)=Pair(w*0.85f,h*1.1f)
fun dreamStage(elapsed:Long)=when{elapsed<DIM_AFTER_MS->DreamStage.SLIDESHOW;elapsed<BLACK_AFTER_MS->DreamStage.DIMMED;else->DreamStage.ALWAYS_ON}

/** How dark the picture gets, 1 for black. */
fun dimAt(elapsed:Long)=when{elapsed<DIM_AFTER_MS->0.25f;elapsed<BLACK_AFTER_MS-FADE_MS->DIMMED;else->1f}
private const val DIMMED=0.7f

/** Outside OLED mode the clock shifts 4 dp each minute against burn-in, to and fro: -8, -4, 0, 4, 8, 4, 0, -4. */
fun driftDp(elapsed:Long):Int{val step=((elapsed/60_000)%8).toInt();return (if(step<=4)step-2 else 6-step)*4}

/**
 * The games' background art already cached on this TV, the screensaver's pictures: one
 * per game, the full-size background over the host's smaller backdrop copy.
 */
fun cachedBackgrounds(art:File):List<File> =art.listFiles()?.flatMap{it.listFiles()?.toList().orEmpty()}.orEmpty()
 .filter{it.isFile&&(it.name.endsWith("-background")||it.name.endsWith("-backdrop"))}
 .groupBy{File(it.parentFile,it.name.substringBeforeLast('-')).path}.map{(_,l)->l.firstOrNull{it.name.endsWith("-background")}?:l.first()}
 .sortedBy{it.path}

/** Along its line, a second. */
private val OLED_SPEED=23.dp
/** The clock's light on black, against its white over the pictures. */
private const val BLACK_LIGHT=0.6f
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
 val black=stage==DreamStage.ALWAYS_ON
 val left=turnOffIn(elapsed,turnOffMs)
 LaunchedEffect(left==0){if(left==0)turnOff()}
 // The games' cached background art, shuffled once per pass; with none, Home's own background.
 val slides by produceState<List<File>?>(null){value=withContext(Dispatchers.IO){cachedBackgrounds(art)}}
 val seed=remember{System.nanoTime()}
 val at=slideAt(elapsed,slides?.size?:0,seed)
 val px=rememberSlideWidth()
 val image by produceState<ImageBitmap?>(null,at,black,slides){
  val list=slides
  value=when{
   black||list==null->null
   else->list.getOrNull(at)?.let{f->withContext(Dispatchers.IO){decodeArt(f,px)}}?:withContext(Dispatchers.Default){HomeGradient.get(context)}
  }
 }
 // Read only where it is drawn. The fade ends as the black stage begins, whichever tick started it.
 val target=dimAt(elapsed)
 val dim=animateFloatAsState(target,if(target==1f)tween((BLACK_AFTER_MS-elapsed).coerceIn(0,FADE_MS).toInt(),easing=LinearEasing) else tween(2000),label="dim")
 BoxWithConstraints(Modifier.fillMaxSize().background(Color.Black)){
  // On black only the clock is drawn, for hours.
  if(!black){
   Crossfade(image,animationSpec=tween(1500),label="slide"){img->
    if(img!=null)Image(img,null,Modifier.fillMaxSize(),contentScale=ContentScale.Crop)
   }
   Box(Modifier.fillMaxSize().drawBehind{drawRect(Color.Black,alpha=dim.value)})
  }
  var clock by remember{mutableStateOf(IntSize.Zero)}
  val ink=remember{ClockInk()}
  val density=LocalDensity.current
  val w=constraints.maxWidth;val h=constraints.maxHeight
  val drift=with(density){driftDp(elapsed).dp.roundToPx()}
  val path=remember(oled&&black,density){if(oled&&black)with(density){OledPath(driftDp(BLACK_AFTER_MS-1).dp.roundToPx().toFloat(),OLED_SPEED.toPx())} else null}
  fun room()=ink.bounds?.let{clockRoom(w.toFloat(),h.toFloat(),clock,it)}?:Rect.Zero
  // Every frame, read only by the layer: the clock's own picture moves by parts of a pixel, and nothing is composed, laid out or drawn anew.
  LaunchedEffect(path,w,h){
   if(path==null)return@LaunchedEffect
   var last=withFrameNanos{it}
   while(true)withFrameNanos{path.step(((it-last)/1e9f).coerceAtMost(0.1f),room());last=it}
  }
  DreamClock(l.showDate,black,left,ink,Modifier.onSizeChanged{clock=it}.graphicsLayer{
   // A new minute's text stays on the screen in the frame it first shows, before the next step.
   val room=if(path==null)Rect.Zero else room()
   val x=path?.x?:drift.toFloat();val y=path?.y?:drift.toFloat()
   translationX=(w-clock.width)/2f+(if(room.isEmpty)x else x.coerceIn(room.left,room.right))
   translationY=(h-clock.height)/2f+(if(room.isEmpty)y else y.coerceIn(room.top,room.bottom))
  }){1f-(1f-BLACK_LIGHT)*((dim.value-DIMMED)/(1f-DIMMED)).coerceIn(0f,1f)}
 }
}

@Composable
private fun DreamClock(showDate:Boolean,black:Boolean,turnOffIn:Int?,ink:ClockInk,modifier:Modifier,light:()->Float){
 val white=Color.White
 // Over bright art: a soft shadow on the text and a gentle dark glow behind the clock; neither on black.
 val lift=if(black)null else TextLift
 val now by produceState(System.currentTimeMillis()){while(true){value=System.currentTimeMillis();delay(1000)}}
 val context=androidx.compose.ui.platform.LocalContext.current
 val time=remember(now/60_000){android.text.format.DateFormat.getTimeFormat(context).format(java.util.Date(now))}
 val date=remember(now/60_000){java.text.SimpleDateFormat("EEEE, d MMMM",java.util.Locale.getDefault()).format(java.util.Date(now))}
 val notices=AndroidNotices.items.value+AndroidNotices.lastHost
 // The bell's picture leaves a 24th of its box empty on each side.
 val edge=with(LocalDensity.current){18.dp.toPx()}/24
 val bell=remember(edge){ClockInk.Part().apply{own=Rect(edge,edge,edge*23,edge*23)}}
 val needs=notices.count{it.needsYou}
 Column(modifier.then(if(black)Modifier else Modifier.drawBehind{
   // An oval drawn exactly to the gradient's radius: it reaches transparent at its own edge, so no rectangle ever cuts it.
   val (rx,ry)=glowRadii(size.width,size.height)
   scale(1f,ry/rx,center){drawCircle(Brush.radialGradient(*GLOW_STOPS,center=center,radius=rx),rx,center)}
  }).graphicsLayer{alpha=light();compositingStrategy=if(black)CompositingStrategy.Offscreen else CompositingStrategy.Auto}.onPlaced{ink.box=it},
  horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(6.dp)){
  InkText(ink,time,DREAM_TIME.copy(color=white,shadow=lift))
  if(showDate)InkText(ink,date,Tv.ItemTitle.copy(fontFamily=null,fontWeight=FontWeight.Normal,color=white.copy(alpha=0.8f),shadow=lift))
  // Small badges: everything under the bell, and the items waiting on the owner.
  if(notices.isNotEmpty())Row(horizontalArrangement=Arrangement.spacedBy(8.dp),verticalAlignment=Alignment.CenterVertically){
   Image(painterResource(R.drawable.ic_bell_ring),null,Modifier.size(18.dp).inked(ink,bell),colorFilter=ColorFilter.tint(white.copy(alpha=0.8f)))
   InkText(ink,notices.size.toString(),Tv.ScreenTitle.copy(fontFamily=null,fontWeight=FontWeight.Normal,color=white.copy(alpha=0.8f),shadow=lift))
   if(needs>0)InkText(ink,"· $needs waiting",Tv.ScreenTitle.copy(fontFamily=null,fontWeight=FontWeight.Normal,color=if(black)white else Tv.Accent))
  }
  if(turnOffIn!=null)InkText(ink,"Turning off in $turnOffIn",Tv.ItemTitle.copy(fontFamily=null,color=white,shadow=lift))
 }
}
