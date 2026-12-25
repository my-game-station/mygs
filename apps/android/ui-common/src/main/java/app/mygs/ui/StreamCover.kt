package app.mygs.ui

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mygs.core.art.ArtKind
import app.mygs.core.library.Game

/** A rotating arc; runs only while shown. */
@Composable
fun Spinner(size:Dp=20.dp,color:Color=MygsColors.Accent){
 val turn by if(LocalLightsStill.current)remember{mutableFloatStateOf(0f)} else rememberInfiniteTransition(label="spin").animateFloat(0f,360f,infiniteRepeatable(tween(900,easing=LinearEasing),RepeatMode.Restart),label="spin")
 Canvas(Modifier.size(size).graphicsLayer{rotationZ=turn}){
  drawArc(color,0f,270f,false,style=Stroke(width=this.size.width/8,cap=StrokeCap.Round))
 }
}

/** What covers the black surface until the first picture: the game's background art, dimmed and fading to the background, with [content] over it. */
@Composable
fun StreamCover(cache:ArtCache,game:Game?,px:Int,post:(()->Unit)->Unit,content:@Composable BoxScope.()->Unit){
 Box(Modifier.fillMaxSize().background(MygsColors.Background)){
  val bg=rememberArt(cache,game,ArtKind.BACKGROUND,px,post)
  if(bg!=null)Image(bg,null,Modifier.fillMaxSize(),contentScale=ContentScale.Crop,filterQuality=FilterQuality.Low,alpha=0.6f)
  Box(Modifier.fillMaxSize().background(Brush.verticalGradient(listOf(Color.Transparent,MygsColors.Background))))
  content()
 }
}
