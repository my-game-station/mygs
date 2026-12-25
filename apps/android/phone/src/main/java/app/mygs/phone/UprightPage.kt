package app.mygs.phone

import android.graphics.Bitmap
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import app.mygs.ui.MygsColors
import app.mygs.ui.BasicText
import app.mygs.ui.Cue
import app.mygs.ui.R
import app.mygs.ui.boxBlur
import app.mygs.ui.dimOver
import app.mygs.ui.tap
import app.mygs.ui.tr
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** As large as the window and over all of it, wherever it stands in the page; it takes no more room there than it is given. */
@Composable
fun Modifier.wholeWindow():Modifier {
 val whole=LocalWindowInfo.current.containerSize
 return layout{m,c->
  val p=m.measure(Constraints.fixed(whole.width,whole.height))
  layout(c.maxWidth.takeIf{c.hasBoundedWidth}?:c.minWidth,c.maxHeight.takeIf{c.hasBoundedHeight}?:c.minHeight){
   val at=coordinates?.positionInRoot()?:Offset.Zero
   p.place(-at.x.roundToInt(),-at.y.roundToInt())
  }
 }
}

/** The blurred picture is made this small and drawn up to the window: a blur has no detail to lose. */
private const val SOFT_W=96
private const val SOFT_R=4
/** How dark the ground lies over it, so words read on any picture. */
private const val SOFT_DIM=0.55f

/** The picture behind a game's page (its cover, else [PhoneApp.backdropImage]), blurred and dimmed; null until it is made, or without one. */
@Composable
fun rememberSoft(image:ImageBitmap?):ImageBitmap? {
 val soft by produceState<ImageBitmap?>(null,image){
  value=image?.let{withContext(Dispatchers.Default){runCatching{
   // A copy first: a picture in graphics memory has no pixels to read.
   val plain=it.asAndroidBitmap().copy(Bitmap.Config.ARGB_8888,false)
   val h=(plain.height*SOFT_W/plain.width.coerceAtLeast(1)).coerceAtLeast(1)
   val small=Bitmap.createScaledBitmap(plain,SOFT_W,h,true)
   val px=IntArray(SOFT_W*h).also{p->small.getPixels(p,0,SOFT_W,0,0,SOFT_W,h)};val tmp=IntArray(px.size)
   repeat(3){boxBlur(px,SOFT_W,h,SOFT_R,tmp)}
   dimOver(px,MygsColors.Background.copy(alpha=SOFT_DIM).toArgb())
   Bitmap.createBitmap(px,SOFT_W,h,Bitmap.Config.ARGB_8888).asImageBitmap()
  }.getOrNull()}}
 }
 return soft
}

/** Draws [image] over the whole of this, cut evenly at the sides that stand over. */
fun DrawScope.drawCover(image:ImageBitmap,alpha:Float=1f){
 val k=max(size.width/image.width,size.height/image.height)
 val w=(image.width*k).roundToInt();val h=(image.height*k).roundToInt()
 drawImage(image,dstOffset=IntOffset(((size.width-w)/2).roundToInt(),((size.height-h)/2).roundToInt()),dstSize=IntSize(w,h),alpha=alpha,filterQuality=FilterQuality.High)
}

/**
 * A side sheet, upright: a page over the whole window with Back and its [title]. On a game's page the game's picture
 * lies behind it, blurred; elsewhere the app's own ground. [name]: the title is a name, which can be long. A controller's focus stays in it.
 */
@Composable
internal fun SheetPage(title:String,name:Boolean,onClose:()->Unit,content:@Composable BoxScope.()->Unit){
 val app=LocalPhone.current;val nav=app.nav
 DisposableEffect(Unit){nav.sheets++;onDispose{nav.sheets--}}
 val top=nav.top as? Route.Game
 val soft=if(top!=null)rememberSoft(rememberPageCover(app,backdropOf(app,top)).image?:app.backdropImage) else null
 Box(Modifier.wholeWindow().pointerInput(Unit){detectTapGestures{}}){
  Fields()
  soft?.let{Canvas(Modifier.fillMaxSize()){drawCover(it)}}
  // As plain room: the page under this one has already taken the insets, but this one lies over the whole window.
  Column(Modifier.fillMaxSize().padding(WindowInsets.safeDrawing.asPaddingValues()).padding(horizontal=4.dp).focusProperties{onExit={cancelFocusChange()}}.focusGroup()){
   PageTop(title,name,Modifier.padding(horizontal=8.dp),onClose)
   Box(Modifier.weight(1f).fillMaxWidth(),content=content)
  }
 }
}

/** The top of an upright page that lies over another: Back, its [title], and what it offers there ([end]). */
@Composable
internal fun PageTop(title:String,name:Boolean=false,modifier:Modifier=Modifier,onBack:()->Unit,end:@Composable ()->Unit={})=
 Row(modifier.fillMaxWidth().height(Phone.HeadHeight),Arrangement.spacedBy(12.dp),Alignment.CenterVertically){
  BackButton(onClick=onBack)
  BasicText(title,Modifier.weight(1f),style=if(name)Phone.ItemTitle else Phone.PageTitle,maxLines=1,overflow=TextOverflow.Ellipsis)
  end()
 }

/** Back on an upright page, for a finger only: B is Back, and a controller's focus never lands on it. */
@Composable
internal fun BackButton(modifier:Modifier=Modifier,onClick:()->Unit)=
 Box(modifier.size(44.dp).focusProperties{canFocus=false}.semantics{contentDescription=tr("Back")}.tap(Cue.BACK,onClick).padding(2.dp).clip(CircleShape).background(MygsColors.Background.copy(alpha=0.45f)),Alignment.Center){
  // The chevron points forward; turned round it points back, in Arabic too.
  Image(painterResource(R.drawable.ic_chevron_right),null,Modifier.size(20.dp).graphicsLayer{rotationZ=180f},colorFilter=ColorFilter.tint(MygsColors.Foreground))
 }

/** One tab of a panel or of Settings: its icon, its name, whether it is open and what a tap does. */
class StripTab(val key:String,val icon:Int,val label:String,val selected:Boolean,val tap:()->Unit)

/** The tabs of a panel, upright: icons in a row, the open one with its name. For a finger only, as the rail sideways ([RailTab]). */
@Composable
fun TabStrip(tabs:List<StripTab>,modifier:Modifier=Modifier)=
 Row(modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),Arrangement.spacedBy(2.dp),Alignment.CenterVertically){
  tabs.forEach{t->androidx.compose.runtime.key(t.key){
   val view=remember{BringIntoViewRequester()}
   LaunchedEffect(t.selected){if(t.selected)view.bringIntoView()}
   val ink=if(t.selected)MygsColors.Foreground else MygsColors.Muted
   Row(Modifier.height(44.dp).bringIntoViewRequester(view).semantics{if(!t.selected)contentDescription=tr(t.label)}.focusProperties{canFocus=false}.tap(null,t.tap).padding(vertical=2.dp)
    .clip(RoundedCornerShape(Phone.ControlRadius)).background(if(t.selected)Color.White.copy(alpha=0.16f) else Color.Transparent).padding(horizontal=if(t.selected)12.dp else 11.dp),
    Arrangement.spacedBy(7.dp),Alignment.CenterVertically){
    Image(painterResource(t.icon),null,Modifier.size(19.dp),colorFilter=ColorFilter.tint(ink))
    if(t.selected)BasicText(t.label,style=Phone.Caption.copy(color=ink,fontWeight=FontWeight.SemiBold),maxLines=1)
   }
  }}
 }
