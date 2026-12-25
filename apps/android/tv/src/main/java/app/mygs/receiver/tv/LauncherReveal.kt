package app.mygs.receiver.tv

import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.remember
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.LayerOutsets
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.transformLatest
import app.mygs.core.library.HostStatus

/** Games show once their shelf is ready, or at once when no host can bring games (none, or none still checking). */
internal fun gamesSettled(known:Boolean,shelfReady:Boolean,statuses:List<HostStatus>)=
 if(known)shelfReady else statuses.none{it==HostStatus.CHECKING}

internal fun launcherReady(appsKnown:Boolean,page:List<String>?,decoded:Set<String>,gradientReady:Boolean,inputsKnown:Boolean=true,showInputs:Boolean=true)=
 appsKnown&&(!showInputs||inputsKnown)&&page!=null&&page.all(decoded::contains)&&gradientReady

internal class HeldStartKeys<T>(var holding:Boolean){
 private val pending=ArrayDeque<T>()

 fun offer(key:T):Boolean{
  if(!holding)return false
  pending.addLast(key)
  return true
 }

 fun release(deliver:(T)->Unit){
  holding=false
  while(pending.isNotEmpty())deliver(pending.removeFirst())
 }
}

internal class LauncherReveal(val cold:Boolean){
 var gradient by mutableStateOf<ImageBitmap?>(null)
 var visibleApps by mutableStateOf<List<String>?>(null)
 var banners by mutableStateOf(emptyMap<String,BannerArt?>())
 val bar=Animatable(if(cold)0f else 1f)
 val apps=Animatable(if(cold)0f else 1f)
 val inputs=Animatable(if(cold)0f else 1f)
 val games=Animatable(if(cold)0f else 1f)
 var inputsShown by mutableStateOf(false)
 var gamesShown by mutableStateOf(false)
 val keptRowsShown=kotlinx.coroutines.CompletableDeferred<Unit>()

 private val effects=Animatable(if(cold)0f else 1f)
 val effectStrength:()->Float={effects.value}
 var artRevision by mutableIntStateOf(0);private set

 fun rowsIn(gamesUnavailable:Boolean)=inputsShown&&inputs.value==1f&&
  (gamesShown&&games.value==1f||gamesUnavailable)

 fun artArrived(){if(effects.value==0f)artRevision++}

 suspend fun showEffects(reduced:Boolean){effects.revealTo(Motion.startReveal(reduced))}

 /** When Inputs is enabled, its first scan or kept list must be known before Home shows. */
 fun ready(appsKnown:Boolean,inputsKnown:Boolean,showInputs:Boolean)=launcherReady(appsKnown,visibleApps,banners.keys,gradient!=null,inputsKnown,showInputs)

 suspend fun showHome(reduced:Boolean){
  bar.revealTo(Motion.startReveal(reduced))
  apps.revealTo(Motion.startReveal(reduced))
 }
}

/**
 * Runs a reveal from outside composition (the activity's own coroutines): Compose's main dispatcher brings the frame clock
 * an Animatable needs, which lifecycleScope lacks.
 */
internal suspend fun Animatable<Float,*>.revealTo(spec:androidx.compose.animation.core.AnimationSpec<Float>){
 kotlinx.coroutines.withContext(androidx.compose.ui.platform.AndroidUiDispatcher.Main){animateTo(1f,spec)}
}

private const val START_QUIET_MS=1_000L

/** A changed row or art arrival cancels its old timer. The first finished quiet period releases effects once. */
@OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
internal suspend fun <T> awaitQuietStart(updates:Flow<T>,rowsIn:(T)->Boolean,wait:suspend (Long)->Unit={delay(it)}){
 updates.transformLatest{
  if(rowsIn(it)){
   wait(START_QUIET_MS)
   emit(Unit)
  }
 }.first()
}

internal val LocalStartEffects=staticCompositionLocalOf<()->Float>{{1f}}

// Android draws a translucent shadow with its own color alpha, even with transparent glyphs.
internal fun startupShadowStyle(style:TextStyle,shadow:Shadow)=style.copy(color=Color.Transparent,shadow=shadow)

@Composable
internal fun StartupText(text:String,style:TextStyle,shadow:Shadow?,modifier:Modifier=Modifier,softWrap:Boolean=true){
 val overflow=if(softWrap)TextOverflow.Ellipsis else TextOverflow.Clip
 if(shadow==null){
  BasicText(text,modifier,style,softWrap=softWrap,maxLines=1,overflow=overflow)
  return
 }
 val effects=LocalStartEffects.current
 val shadowStyle=remember(style,shadow){startupShadowStyle(style,shadow)}
 val spread=with(LocalDensity.current){(shadow.blurRadius*2f+shadow.offset.getDistance()).toDp()}
 val room=remember(spread){LayerOutsets(spread,spread,spread,spread)}
 Box(modifier,propagateMinConstraints=true){
  // The layer fades the whole shadow and leaves room for its blur beyond the text bounds.
  BasicText(text,Modifier.matchParentSize().clearAndSetSemantics{}.graphicsLayer{
   alpha=effects()
   outsets=room
  },shadowStyle,softWrap=softWrap,maxLines=1,overflow=overflow)
  BasicText(text,style=style,softWrap=softWrap,maxLines=1,overflow=overflow)
 }
}

internal fun Modifier.startRise(reduced:Boolean,progress:()->Float)=graphicsLayer{
 val shown=progress()
 alpha=shown
 if(!reduced)translationY=16.dp.toPx()*(1f-shown)
 compositingStrategy=CompositingStrategy.ModulateAlpha
}
