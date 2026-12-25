package app.mygs.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Spacer
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.layout.layout
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import kotlinx.coroutines.delay
import kotlin.math.roundToInt
import kotlin.math.sqrt
import app.mygs.core.art.ArtKind
import app.mygs.core.library.Game

/**
 * The game's logo art (its styled title) with the halo its host baked round it ([ArtKind.TITLE]), placed in
 * [modifier]'s box at [alignment]; the plain logo from a host that has no such picture. [name] is drawn with the game's
 * name only when it has no logo or none can be loaded: while one loads the box stays empty.
 * Without [area] the logo fills the box as it is. With it the logo is drawn with that area ([area] times the box's most
 * height squared) within the box's most width and height ([logoSize]), and the box takes the logo's size: compact logos
 * weigh as much as wide ones. The halo lies outside the box. With [nameLate] the name stands in for a logo that is not there after [NAME_AFTER_MS]. With [fade] a logo that was not in memory fades in.
 */
@Composable
fun TitleArt(cache:ArtCache,game:Game?,post:(()->Unit)->Unit,modifier:Modifier,alignment:Alignment=Alignment.Center,area:Float?=null,
 fade:Boolean=false,nameLate:Boolean=false,name:@Composable (String)->Unit){
 if(game==null)return
 val baked=if(game.hasLogo)rememberArtFrame(cache,game,ArtKind.TITLE,ArtKind.TITLE_WIDTH,post) else ArtFrame(null)
 // Asked for only when the host has no baked one.
 val plain=if(game.hasLogo&&baked.image==null&&!baked.pending)rememberArtFrame(cache,game,ArtKind.LOGO,LOGO_PX,post) else ArtFrame(null,baked.pending)
 val logo=remember(baked.image,plain.image){baked.image?.let{Logo(it,ArtKind.TITLE_MARGIN)}?:plain.image?.let{Logo(it,0)}}
 val opacity=if(fade){
  val reveal=remember(game.hostId,game.id){Animatable(logoFirstAlpha(logo!=null))}
  LaunchedEffect(logo){if(logo!=null)reveal.animateTo(1f,tween(220))}
  reveal
 } else null
 var late by remember(game.hostId,game.id){mutableStateOf(false)}
 if(nameLate)LaunchedEffect(game.hostId,game.id){delay(NAME_AFTER_MS);late=true}
 Box(modifier,contentAlignment=alignment){
  if(logo!=null)Spacer(Modifier.semantics{contentDescription=game.name}.logoBox(logo.width.toFloat()/logo.height,area).drawBehind{drawLogo(logo,alignment,opacity?.value?:1f)})
  else if(late||titleIsName(game.hasLogo,plain.pending))name(game.name)
 }
}
const val LOGO_PX=640
/** A kept logo is decoded well before this; longer without anything would look like a start without a game. */
private const val NAME_AFTER_MS=300L

/** A logo's picture with [margin] pixels round its visible part, which alone counts for its size and place. */
internal class Logo(val image:ImageBitmap,val margin:Int){
 val width=(image.width-2*margin).coerceAtLeast(1)
 val height=(image.height-2*margin).coerceAtLeast(1)
}

/** Without [area], the box's most size; with it, the logo's balanced size ([logoSize]) in it. */
private fun Modifier.logoBox(aspect:Float,area:Float?)=layout{m,c->
 val maxW=if(c.hasBoundedWidth)c.maxWidth.toFloat() else c.maxHeight*aspect
 val maxH=if(c.hasBoundedHeight)c.maxHeight.toFloat() else maxW/aspect
 val s=if(area==null)Size(maxW,maxH) else logoSize(aspect,area*maxH*maxH,maxW,maxH)
 val p=m.measure(Constraints.fixed(s.width.roundToInt(),s.height.roundToInt()))
 layout(p.width,p.height){p.place(0,0)}
}

/**
 * A logo [aspect] times as wide as high with [area]:
 * width sqrt(area x aspect), height sqrt(area / aspect), scaled down as a whole to fit [maxW] by [maxH].
 * An area of maxW x maxH or more is the plain fit.
 */
internal fun logoSize(aspect:Float,area:Float,maxW:Float,maxH:Float):Size{
 val w=sqrt(area*aspect);val h=sqrt(area/aspect)
 val k=minOf(1f,maxW/w,maxH/h)
 return Size(w*k,h*k)
}

/** [d]'s visible part fitted in this box at [alignment], its margin outside it: one picture, one draw. */
private fun DrawScope.drawLogo(d:Logo,alignment:Alignment,opacity:Float){
 val (at,fit)=logoPlace(d,IntSize(size.width.roundToInt(),size.height.roundToInt())){alignment.align(it,IntSize(size.width.roundToInt(),size.height.roundToInt()),layoutDirection)}
 drawImage(d.image,dstOffset=at,dstSize=fit,alpha=opacity,filterQuality=FilterQuality.Low)
}
/** Where [d]'s whole picture is drawn in a [box] so that its visible part fits it at [align]. */
internal fun logoPlace(d:Logo,box:IntSize,align:(IntSize)->IntOffset):Pair<IntOffset,IntSize>{
 val s=minOf(box.width.toFloat()/d.width,box.height.toFloat()/d.height)
 val at=align(IntSize((d.width*s).roundToInt(),(d.height*s).roundToInt()));val m=d.margin*s
 return IntOffset((at.x-m).roundToInt(),(at.y-m).roundToInt()) to IntSize((d.image.width*s).roundToInt(),(d.image.height*s).roundToInt())
}

/** Whether a title box draws the name: the game has no logo, or none could be loaded; nothing while one is [pending]. */
internal fun titleIsName(hasLogo:Boolean,pending:Boolean)=!hasLogo||!pending

internal fun logoFirstAlpha(ready:Boolean)=if(ready)1f else 0f
