package app.mygs.receiver.tv

import android.os.Build
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.LayerOutsets
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mygs.ui.FROST_DIM
import app.mygs.ui.LAYER_DIM

/** Where an anchored menu opens: beside its tile, on the right unless the screen has no room there. */
enum class MenuSide{LEFT,RIGHT}
fun menuSide(tileLeft:Float,tileRight:Float,menuWidth:Float,screenWidth:Float,gap:Float)=
 if(tileRight+gap+menuWidth<=screenWidth-gap||tileLeft-gap-menuWidth<gap)MenuSide.RIGHT else MenuSide.LEFT

/** The blur around an open Home menu. */
internal val HOME_FROST_BLUR=12.dp
/** The Home menu's real item and the progress of its existing panel animation, read by draw and layer scopes. */
@Stable
internal class HomeFrost(private val radius:Float,private val strength:()->Float){
 private class Menu(val anchor:String,val progress:()->Float)
 private var menu by mutableStateOf<Menu?>(null)
 val anchor get()=menu?.anchor
 // Cache the radii used during the one startup fade, shared by all layers behind the same menu.
 private val blur=arrayOfNulls<BlurEffect>(BLUR_STEPS+1)
 private val backdropBlur=arrayOfNulls<BlurEffect>(BLUR_STEPS+1)
 private fun blurFor(backdrop:Boolean):BlurEffect?{
  if(Build.VERSION.SDK_INT<31)return null
  val step=(strength()*BLUR_STEPS).toInt()
  if(step==0)return null
  val cache=if(backdrop)backdropBlur else blur
  val r=step*radius/BLUR_STEPS
  return cache[step]?:BlurEffect(r,r,if(backdrop)TileMode.Clamp else TileMode.Decal).also{cache[step]=it}
 }

 fun show(anchor:String,progress:()->Float):()->Unit{
  val layer=Menu(anchor,progress)
  menu=layer
  return {if(menu===layer)menu=null}
 }

 /** Keep a single fixed effect on the existing layer until the menu is gone. Only its dim tracks the slide. */
 fun Modifier.aroundMenu(keep:()->Boolean={false},outset:Dp=0.dp):Modifier=graphicsLayer{
  if(menu!=null&&!keep()){
   val softened=blurFor(backdrop=false)
   renderEffect=softened
   if(softened!=null&&outset.value>0f)outsets=LayerOutsets(outset)
   alpha=1f-dim()
   if(softened==null)compositingStrategy=CompositingStrategy.ModulateAlpha
  }
 }

 /** Dim the opaque backdrop without a scrim covering the sharp artwork. */
 fun Modifier.backdropFrost():Modifier=drawWithContent{
  drawContent()
  val alpha=dim()
  if(alpha>0f)drawRect(Tv.Background,alpha=alpha)
 }.graphicsLayer{if(menu!=null)renderEffect=blurFor(backdrop=true)}

 private fun dim()=(menu?.progress?.invoke()?:0f)*
  (if(Build.VERSION.SDK_INT<31)LAYER_DIM else LAYER_DIM+(FROST_DIM-LAYER_DIM)*strength())
}

@Composable
internal fun rememberHomeFrost(strength:()->Float):HomeFrost{
 val radius=with(LocalDensity.current){HOME_FROST_BLUR.toPx()}
 return remember(radius,strength){HomeFrost(radius,strength)}
}

private const val BLUR_STEPS=12

internal const val GAME_FROST_ANCHOR="game"
internal val LocalHomeFrost=staticCompositionLocalOf<HomeFrost?>{null}
