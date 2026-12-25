package app.mygs.receiver.tv

import android.graphics.drawable.LayerDrawable
import android.os.SystemClock
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.platform.LocalContext
import app.mygs.receiver.R
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

private const val SPLASH_GRACE_MS=300L

internal fun showLiveSplash(cold:Boolean,ready:Boolean,elapsedMs:Long)=cold&&!ready&&elapsedMs>=SPLASH_GRACE_MS

internal fun startOnGames(startOn:String,appsFocused:Boolean,gamesReady:Boolean,interacted:Boolean)=
 startOn=="games"&&appsFocused&&gamesReady&&!interacted

/**
 * Keep the window picture still during the grace period. A fast Home replaces it directly.
 * After the pulse starts, Home fades over the opaque splash in a single transition.
 */
@Composable
internal fun TvStartup(cold:Boolean,since:Long,ready:()->Boolean,reduced:Boolean,modifier:Modifier,shown:()->Unit,content:@Composable ()->Unit){
 val home=!cold||ready()
 var live by remember{mutableStateOf(false)}
 var finished by remember{mutableStateOf(false)}
 val fade=remember{Animatable(0f)}
 LaunchedEffect(cold,home){
  if(!home){
   val remaining=SPLASH_GRACE_MS-(SystemClock.uptimeMillis()-since)
   if(remaining>0)delay(remaining)
   live=showLiveSplash(cold,ready(),SystemClock.uptimeMillis()-since)
  }else if(cold&&live){
   fade.animateTo(1f,Motion.startFade(reduced))
   finished=true
  }else finished=true
 }
 val fading=cold&&live&&!finished
 Box(modifier.fillMaxSize()){
  if(!home||fading)StartPicture(live&&!home&&!reduced)
  if(home){
   val view=LocalView.current
   val reported=remember{booleanArrayOf(false)}
   Box(Modifier.fillMaxSize().then(if(fading)Modifier.graphicsLayer{alpha=fade.value} else Modifier).drawWithContent{
    drawContent()
    if(!reported[0]&&(!fading||fade.value==1f)){reported[0]=true;view.post{shown()}}
   }){content()}
  }
 }
}

@Composable
private fun StartPicture(pulse:Boolean){
 val context=LocalContext.current
 val drawable=remember(context){context.getDrawable(R.drawable.tv_start)!!.mutate() as LayerDrawable}
 val logo=remember(drawable){drawable.findDrawableByLayerId(R.id.start_logo)}
 val glow=remember{Animatable(1f)}
 LaunchedEffect(pulse){
  if(pulse)glow.animateTo(0.78f,infiniteRepeatable(Motion.startPulse(),RepeatMode.Reverse))
 }
 // Android 11 and earlier use this drawable for the starting window too, with the same bounds and gravity.
 Canvas(Modifier.fillMaxSize()){
  val w=size.width.roundToInt();val h=size.height.roundToInt()
  if(drawable.bounds.width()!=w||drawable.bounds.height()!=h)drawable.setBounds(0,0,w,h)
  logo.alpha=(glow.value*255).roundToInt()
  drawIntoCanvas{drawable.draw(it.nativeCanvas)}
 }
}
