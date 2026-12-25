package app.mygs.phone

import android.graphics.Bitmap
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import app.mygs.core.art.ArtKind
import app.mygs.core.library.Game
import app.mygs.ui.boxBlur
import app.mygs.ui.rememberArtFrame
import kotlin.math.max
import kotlin.math.roundToInt

/** The host's larger cover, 600x900 at most: what a game's page upright shows across its whole width. */
const val PAGE_COVER_PX=600

/** A game's cover for its page upright. [waiting]: neither copy is here yet, and one may still come. */
class PageCover(val image:ImageBitmap?,val waiting:Boolean)

/**
 * The cover that fills [game]'s page upright. The Library's small copy stands in at once, so the
 * page opens with its own picture. A picture wider than tall is no cover: the page keeps its background and logo then.
 */
@Composable
fun rememberPageCover(app:PhoneApp,game:Game?):PageCover {
 val large=rememberArtFrame(app.art,game,ArtKind.COVER,PAGE_COVER_PX,app.post)
 val small=rememberArtFrame(app.art,game,ArtKind.COVER,app.tilePx.takeIf{it>0}?:ArtKind.THUMB_WIDTH,app.post)
 val image=large.image?:small.image
 return PageCover(image?.takeIf{it.height>=it.width},image==null&&(large.pending||small.pending))
}

/** The picture is made this small for its blur: a blur has no detail to lose. */
private const val BLUR_W=96
private const val BLUR_R=4
/** How far the cover runs into its blurred colours at its top and at its bottom, in parts of its width. */
private const val TOP_RUN=0.095f
private const val BOTTOM_RUN=0.195f

/** [image] in a few pixels, for a blur; quick enough to make while the page is composed. */
private fun small(image:ImageBitmap):Triple<IntArray,Int,Int>? =runCatching{
 // A copy first: a picture in graphics memory has no pixels to read.
 val plain=image.asAndroidBitmap().let{if(it.config==Bitmap.Config.ARGB_8888)it else it.copy(Bitmap.Config.ARGB_8888,false)}
 val h=(plain.height*BLUR_W/plain.width).coerceAtLeast(1)
 val b=Bitmap.createScaledBitmap(plain,BLUR_W,h,true)
 Triple(IntArray(BLUR_W*h).also{b.getPixels(it,0,BLUR_W,0,0,BLUR_W,h)},BLUR_W,h)
}.getOrNull()

/** [image] blurred: what a game's page starts with until its background is here. */
fun blurred(image:ImageBitmap):ImageBitmap? =small(image)?.let{(px,w,h)->
 repeat(3){boxBlur(px,w,h,BLUR_R)}
 Bitmap.createBitmap(px,w,h,Bitmap.Config.ARGB_8888).asImageBitmap()
}

/**
 * The blurred colours round a cover, three covers high: the cover mirrored above and below itself, so its colours go on
 * without an edge, and clear where the sharp cover shows.
 */
fun coverRound(image:ImageBitmap):ImageBitmap? =small(image)?.let{(px,w,h)->Bitmap.createBitmap(roundPixels(px,w,h),w,h*3,Bitmap.Config.ARGB_8888).asImageBitmap()}
internal fun roundPixels(px:IntArray,w:Int,h:Int):IntArray {
 val out=IntArray(w*h*3)
 for(y in 0 until h){
  px.copyInto(out,(h-1-y)*w,y*w,(y+1)*w);px.copyInto(out,(h+y)*w,y*w,(y+1)*w);px.copyInto(out,(3*h-1-y)*w,y*w,(y+1)*w)
 }
 repeat(3){boxBlur(out,w,h*3,BLUR_R)}
 for(y in 0 until h){
  val clear=minOf(y/(w*TOP_RUN),(h-1-y)/(w*BOTTOM_RUN),1f)
  val a=((1f-clear)*255).roundToInt()
  for(i in (h+y)*w until (h+y+1)*w)out[i]=out[i] and 0xFFFFFF or (a shl 24)
 }
 return out
}

/** Where a cover of [w] x [h] pixels stands on a page [page] large: across its width, from [top] down. Its height and the room under it. */
internal fun coverPlace(page:Size,top:Float,w:Int,h:Int):Pair<Float,Float> {
 val height=page.width*h/w
 // The mirrored cover below reaches the page's end even under a short cover.
 return height to max(height,page.height-top-height)
}

/** The cover across the page with its colours round it ([coverRound]). */
fun DrawScope.drawPageCover(cover:ImageBitmap,round:ImageBitmap,top:Float){
 val (h,below)=coverPlace(size,top,cover.width,cover.height)
 val w=size.width.roundToInt();val y=top.roundToInt();val tall=h.roundToInt()
 drawImage(cover,dstOffset=IntOffset(0,y),dstSize=IntSize(w,tall),filterQuality=FilterQuality.High)
 val third=round.height/3
 drawImage(round,srcSize=IntSize(round.width,third*2),dstOffset=IntOffset(0,y-tall),dstSize=IntSize(w,tall*2),filterQuality=FilterQuality.High)
 drawImage(round,srcOffset=IntOffset(0,third*2),srcSize=IntSize(round.width,third),dstOffset=IntOffset(0,y+tall),dstSize=IntSize(w,below.roundToInt()),filterQuality=FilterQuality.High)
}

/**
 * What lies behind a game's page: its [own] background, else what is [kept] when that is this game's, else its cover
 * blurred ([standIn]) while the background [pending]s. Never another game's picture.
 */
internal fun <T:Any> pagePicture(own:T?,kept:T?,keptIsOwn:Boolean,pending:Boolean,standIn:()->T?):T? =
 own?:if(!pending)null else kept.takeIf{keptIsOwn}?:standIn()

/** The cover's blur, made once a game. */
@Composable
fun rememberCoverRound(image:ImageBitmap?):ImageBitmap? =remember(image){image?.let(::coverRound)}
