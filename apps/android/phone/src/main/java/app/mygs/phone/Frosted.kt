package app.mygs.phone

import android.os.Build
import android.os.PowerManager
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.layout.findRootCoordinates
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import app.mygs.ui.MygsColors
import app.mygs.ui.FROST_DIM
import app.mygs.ui.LAYER_DIM
import app.mygs.ui.LocalFrost
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** The fine edge of a side sheet: the launcher's. A window's is [MygsColors.Line]. */
val SHEET_EDGE=MygsColors.Foreground.copy(alpha=0.12f)
/** A sheet's or window's own ground: solid, with a fine [edge]. */
fun Modifier.solid(edge:Color)=RoundedCornerShape(Phone.CardRadius).let{clip(it).background(MygsColors.Surface).border(1.dp,edge,it)}

/** How long a sheet waits for the page's copy before it shows without it. */
private const val COPY_WAIT_MS=100L

/**
 * The page behind a side sheet or the notifications, as in the launcher: copied once as they open, blurred and dimmed.
 * Before Android 12, while saving power or with reduced motion it is only dimmed. [content] shows once the copy is
 * taken, so it is not in it.
 */
@Composable
fun FrostedPage(modifier:Modifier,content:@Composable BoxScope.()->Unit){
 val app=LocalPhone.current;val context=LocalContext.current;val source=LocalFrost.current
 val frost=remember{source.takeIf{Build.VERSION.SDK_INT>=31&&!app.settings.reducedMotion&&context.getSystemService(PowerManager::class.java)?.isPowerSaveMode!=true}}
 var copied by remember{mutableStateOf(frost==null)}
 var page by remember{mutableStateOf<ImageBitmap?>(null)}
 val fade=remember{Animatable(0f)}
 LaunchedEffect(Unit){
  if(frost==null)return@LaunchedEffect
  launch{delay(COPY_WAIT_MS);copied=true}
  page=frost.snapshot(MygsColors.Background.copy(alpha=FROST_DIM).toArgb()){copied=true}
  copied=true
  if(page!=null)fade.animateTo(1f,Motion.micro())
 }
 // Where this box sits in its window: the copy and the dim reach past it, over the top bar and the screen's edges.
 val at=remember{IntArray(4)}
 Box(Modifier.fillMaxSize().onGloballyPositioned{c->val p=c.positionInWindow();val root=c.findRootCoordinates().size;at[0]=p.x.toInt();at[1]=p.y.toInt();at[2]=root.width;at[3]=root.height}
  .drawBehind{
   if(!copied)return@drawBehind
   val from=IntOffset(-at[0],-at[1]);val whole=IntSize(at[2],at[3]);val k=fade.value
   if(k<1f)drawRect(MygsColors.Background,Offset(from.x.toFloat(),from.y.toFloat()),Size(whole.width.toFloat(),whole.height.toFloat()),alpha=LAYER_DIM)
   page?.let{drawImage(it,dstOffset=from,dstSize=whole,alpha=k,filterQuality=FilterQuality.Low)}
  }.then(modifier).graphicsLayer{alpha=if(copied)1f else 0f},content=content)
}
