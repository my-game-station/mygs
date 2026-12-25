package app.mygs.ui

import androidx.compose.animation.core.*
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.BiasAlignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ColorMatrix
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.mygs.core.art.ArtKind
import app.mygs.core.library.*
import app.mygs.core.library.LibraryModel

/**
 * A library cover's sizes: the TV's ten-foot ones and the phone's. [pill] is the tags' height
 * (desktop `--pill`), [inset] their distance from the cover's edges.
 */
data class CoverSizes(
 val pill:Dp,val inset:Dp,val heart:Dp,
 /** The origin and Offline tags' text. */
 val tag:TextUnit,
 /** The status word, and its percent over a cover being downloaded ([clockPercent]) or updated. */
 val label:TextUnit,val clockPercent:TextUnit,val percent:TextUnit,
 /** The name drawn when a cover has no art, and the room around it. */
 val name:TextStyle,val namePad:Dp,
 /** The updating line along the top edge. */
 val line:Dp,
 /** The status pill's padding inside and its margin to the cover's sides. */
 val badgeX:Dp,val badgeY:Dp,val badgeMargin:Dp,
){
 companion object {
  val TV=CoverSizes(24.dp,6.dp,18.dp,11.sp,12.sp,24.sp,20.sp,TextStyle(fontSize=12.sp,color=MygsColors.Foreground,textAlign=TextAlign.Center),10.dp,4.dp,12.dp,7.dp,8.dp)
  /** A 72 dp phone cover: the smallest type role is 11 (docs/design.md section 8). */
  val PHONE=CoverSizes(16.dp,4.dp,12.dp,11.sp,11.sp,16.sp,14.sp,TextStyle(fontSize=11.sp,color=MygsColors.Foreground,textAlign=TextAlign.Center),6.dp,3.dp,6.dp,3.dp,4.dp)
 }
}

/**
 * What a library cover shows inside its rounded box (shared by the TV and phone): the art, dimmed
 * when not installed and filling in clockwise while it downloads; the job status in the centre;
 * the store mark bottom left; Offline, or the spanner of a game that needs its setup, top left; the red heart top right. The host is not on the cover: the game's info shows it. [job] and [offline] come from the tile ([Shown]), not the hosts: a poll
 * that changes another tile does not draw this one again. [setup]: no copy of the title plays and this one waits for its setup.
 */
@Composable
fun CoverFace(cache:ArtCache,t:Title,game:Game,job:GameJob?,offline:Boolean,px:Int,post:(()->Unit)->Unit,sizes:CoverSizes,modifier:Modifier=Modifier.fillMaxSize(),
 arrival:FiniteAnimationSpec<Float>?=null,onCoverDrawn:(()->Unit)?=null,
 skeletonUntilDecoded:Boolean=false,onDecoded:(()->Unit)?=null,stillRing:Boolean=true,setup:Boolean=false,decoration:@Composable androidx.compose.foundation.layout.BoxScope.()->Unit={}){
 val art=rememberArtFrame(cache,game,ArtKind.COVER,px,post,cancelOnDispose=skeletonUntilDecoded)
 val cover=art.image
 val fade=arrival?.let{spec->
  val alpha=androidx.compose.runtime.remember(cache,game.hostId,game.id,px){
   Animatable(coverStartAlpha(skeletonUntilDecoded,cover!=null,cache.coverRevealed(cover)))
  }
  androidx.compose.runtime.LaunchedEffect(alpha,cover){
   if(cover==null)alpha.snapTo(0f)
   else{
    if(alpha.value<1f)alpha.animateTo(1f,spec)
    if(skeletonUntilDecoded)cache.markCoverRevealed(cover)
   }
  }
  alpha
 }
 if(!showCoverFace(skeletonUntilDecoded,art.pending))return
 if(cover!=null&&onDecoded!=null)androidx.compose.runtime.LaunchedEffect(cover){onDecoded()}
 val arrivalModifier=if(fade!=null||onCoverDrawn!=null)Modifier.drawWithContent{
  if((fade?.value?:1f)>0f){drawContent();onCoverDrawn?.invoke()}
 }.graphicsLayer{alpha=fade?.value?:1f} else Modifier
 val status=job?.let(::coverStatus)
 // A game being downloaded is grey and its colour sweeps in clockwise with the progress.
 val clock=fillsIn(game,job)
 // A copy to set up is grey while no other copy of its title plays, on an offline host too.
 val grey=setup||game.needsSetup&&offline
 val dimmed=!game.installed&&!game.needsSetup&&!clock
 Box(modifier.then(if(skeletonUntilDecoded&&cover!=null)arrivalModifier else Modifier)){
  if(cover!=null){
   val filter=when{clock->GREY_DARK;grey->GREY;dimmed->FADED;else->null}
   Image(cover,t.name,Modifier.fillMaxSize().then(if(skeletonUntilDecoded)Modifier else arrivalModifier),contentScale=ContentScale.Crop,filterQuality=FilterQuality.Low,colorFilter=filter)
   if(clock){
    val sweep=jobGlide((status?.percent?:0)/100f)
    Image(cover,null,Modifier.fillMaxSize().clockwise{sweep.value},contentScale=ContentScale.Crop,filterQuality=FilterQuality.Low,colorFilter=sweepFilter(status))
   }
  } else Box(Modifier.fillMaxSize().padding(sizes.namePad),Alignment.Center){CoverText(t.name,sizes.name,maxLines=3)}
  // A job darkens the cover a little so the status in the centre reads.
  if(status!=null)Box(Modifier.fillMaxSize().background(jobScrim(clock)))
  Origin(cache,post,t,game,sizes,Modifier.align(Alignment.BottomStart).padding(start=sizes.inset,bottom=sizes.inset))
  // A running game: a green ring and the Playing tag with its breathing light, top left.
  val playing=game.isPlaying
  // The phone draws its own breathing ring outside the cover's clip ([stillRing] false).
  if(playing&&stillRing)Box(Modifier.fillMaxSize().border(3.dp,MygsColors.Ok))
  when {
   playing->Row(Modifier.align(Alignment.TopStart).padding(sizes.inset).height(sizes.pill).coverPill().padding(horizontal=sizes.pill/3),
    verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(sizes.pill/5)){
    LiveDot(sizes.pill*7/16)
    CoverText("Playing",tagText(sizes))
   }
   status!=null->JobMarks(status,clock,sizes)
   // Known offline only: at start the kept library is drawn before its host answered.
   (game.installed||game.needsSetup)&&offline->Row(Modifier.align(Alignment.TopStart).padding(sizes.inset).height(sizes.pill).coverPill().padding(horizontal=sizes.pill/3),
    verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(4.dp)){
    Image(painterResource(R.drawable.ic_wifi_off),null,Modifier.size(sizes.pill*13/24),colorFilter=ColorFilter.tint(MygsColors.Warn))
    CoverText("Offline",tagText(sizes).copy(color=MygsColors.Warn))
   }
   setup->Box(Modifier.align(Alignment.TopStart).padding(sizes.inset).size(sizes.pill).coverPill(),Alignment.Center){
    Image(painterResource(R.drawable.ic_wrench),null,Modifier.size(sizes.pill*4/7),colorFilter=ColorFilter.tint(MygsColors.Foreground))
   }
  }
  // A favorite: the red heart top right, on the tags' line (Library.svelte `.card-heart`).
  if(t.favorite)Canvas(Modifier.align(Alignment.TopEnd).padding(top=sizes.inset+(sizes.pill-sizes.heart)/2,end=sizes.inset).size(sizes.heart)){
   val heart=heartPath(size.width)
   translate(top=1.dp.toPx()){drawPath(heart,Color.Black.copy(alpha=0.6f))}
   drawPath(heart,MygsColors.Favorite)
  }
  decoration()
 }
}

/**
 * The game page's cover with the library tile's job look: a game being downloaded is grey and
 * fills in clockwise with its percent in the centre; an update shows its status and a line along the top edge.
 */
@Composable
fun JobCoverArt(cover:androidx.compose.ui.graphics.ImageBitmap?,name:String,game:Game,job:GameJob?,sizes:CoverSizes,modifier:Modifier=Modifier.fillMaxSize()){
 val status=job?.let(::coverStatus)
 val clock=fillsIn(game,job)
 Box(modifier){
  if(cover!=null){
   Image(cover,name,Modifier.fillMaxSize(),contentScale=ContentScale.Crop,filterQuality=FilterQuality.Low,colorFilter=if(clock)GREY_DARK else null)
   val sweep=jobGlide((status?.percent?:0)/100f)
   if(clock)Image(cover,null,Modifier.fillMaxSize().clockwise{sweep.value},contentScale=ContentScale.Crop,filterQuality=FilterQuality.Low,colorFilter=sweepFilter(status))
  }
  if(status!=null){
   Box(Modifier.fillMaxSize().background(jobScrim(clock)))
   JobMarks(status,clock,sizes)
  }
 }
}

/**
 * A job's fraction gliding linearly from one reading to the next over one read interval [ms]: it only heads for
 * the real value it was given, never past it. Read the state in a draw block so only the drawing repeats.
 */
@Composable
fun jobGlide(target:Float,ms:Int=LibraryModel.ACTIVE_POLL_MS.toInt())=
 androidx.compose.animation.core.animateFloatAsState(target.coerceIn(0f,1f),
  if(LocalLightsStill.current)androidx.compose.animation.core.snap() else androidx.compose.animation.core.tween(ms,easing=androidx.compose.animation.core.LinearEasing),label="glide")

/** Draws only the part of the content swept clockwise from 12 o'clock through [sweep] of a turn. */
private fun Modifier.clockwise(sweep:()->Float)=drawWithContent{
 val r=size.maxDimension
 clipPath(Path().apply{moveTo(size.width/2,size.height/2);arcTo(Rect(size.width/2-r,size.height/2-r,size.width/2+r,size.height/2+r),-90f,360f*sweep(),false);close()}){this@drawWithContent.drawContent()}
}
/** A game being downloaded fills in with its colour. A setup is no download: its cover stays grey, with the bar. */
private fun fillsIn(game:Game,job:GameJob?)=job?.isDownloadTransfer()==true&&!game.installed&&!game.needsSetup
private fun sweepFilter(status:CoverStatus?)=if(status?.tone==Tone.PAUSED||status?.tone==Tone.FAILED)DIM else null
/** A job darkens the cover a little so the status in the centre reads. */
private fun jobScrim(clock:Boolean)=if(clock)Brush.verticalGradient(0.6f to Color.Transparent,1f to Color.Black.copy(alpha=0.66f))
 else Brush.verticalGradient(0f to Color.Black.copy(alpha=0.53f),0.4f to Color.Black.copy(alpha=0.2f),1f to Color.Black.copy(alpha=0.73f))
/** The job's status in the centre and, for an installed game that is updating, a line along the top edge (none while queued, as on the desktop). */
@Composable
private fun androidx.compose.foundation.layout.BoxScope.JobMarks(status:CoverStatus,clock:Boolean,sizes:CoverSizes){
 StatusBadge(status,clock,sizes,Modifier.align(BiasAlignment(0f,if(clock)0f else -0.12f)))
 if(!clock){
  val ink=when(status.tone){Tone.PAUSED->MygsColors.Muted;Tone.FAILED->MygsColors.Danger;else->MygsColors.Accent}
  ProgressLine(status.percent?.let{it/100f},status.tone==Tone.RUNNING,ink,Color.White.copy(alpha=0.15f),Modifier.align(Alignment.TopStart).height(sizes.line))
 }
}

internal fun showCoverFace(skeletonUntilDecoded:Boolean,pending:Boolean)=!skeletonUntilDecoded||!pending

internal fun coverStartAlpha(launcher:Boolean,cached:Boolean,revealed:Boolean)=
 if(cached&&(!launcher||revealed))1f else 0f

@Composable
private fun CoverText(text:String,style:TextStyle,modifier:Modifier=Modifier,maxLines:Int=1)=BasicText(text,modifier,style=style,maxLines=maxLines,overflow=TextOverflow.Ellipsis)

private val CAPTION_SHADOW=Shadow(Color.Black,Offset(0f,1.5f),4f)
/** Not installed: almost no colour, less contrast, darker (Tile.svelte `.dimmed`). */
private val FADED=ColorFilter.colorMatrix(ColorMatrix().apply{setToSaturation(0.08f);timesAssign(ColorMatrix(floatArrayOf(0.434f,0f,0f,0f,23f,0f,0.434f,0f,0f,23f,0f,0f,0.434f,0f,23f,0f,0f,0f,1f,0f)))})
/** Waits for its setup: no colour, under black at 40% (the PC's offline cover). */
private val GREY=ColorFilter.colorMatrix(ColorMatrix().apply{setToSaturation(0f);timesAssign(ColorMatrix(floatArrayOf(0.6f,0f,0f,0f,0f,0f,0.6f,0f,0f,0f,0f,0f,0.6f,0f,0f,0f,0f,0f,1f,0f)))})
/** Being downloaded: grey and dark until its colour sweeps in. */
private val GREY_DARK=ColorFilter.colorMatrix(ColorMatrix().apply{setToSaturation(0f);timesAssign(ColorMatrix(floatArrayOf(0.45f,0f,0f,0f,0f,0f,0.45f,0f,0f,0f,0f,0f,0.45f,0f,0f,0f,0f,0f,1f,0f)))})
private val DIM=ColorFilter.colorMatrix(ColorMatrix(floatArrayOf(0.7f,0f,0f,0f,0f,0f,0.7f,0f,0f,0f,0f,0f,0.7f,0f,0f,0f,0f,0f,1f,0f)))

/** The centre pill (Library.svelte `.cover-badge`): dark, rounded, short words. */
@Composable
private fun CenterBadge(sizes:CoverSizes,modifier:Modifier,content:@Composable ()->Unit){
 Column(modifier.padding(horizontal=sizes.badgeMargin).clip(RoundedCornerShape(12.dp)).background(MygsColors.Background.copy(alpha=0.72f)).padding(horizontal=sizes.badgeX,vertical=sizes.badgeY),
  horizontalAlignment=Alignment.CenterHorizontally){content()}
}

@Composable
private fun StatusBadge(s:CoverStatus,clock:Boolean,sizes:CoverSizes,modifier:Modifier){
 val label=TextStyle(fontSize=sizes.label,fontWeight=FontWeight.Bold,color=if(s.tone==Tone.FAILED)MygsColors.Danger else if(clock)MygsColors.Foreground else MygsColors.Muted,shadow=if(clock)CAPTION_SHADOW else null)
 val percent=TextStyle(fontSize=if(clock)sizes.clockPercent else sizes.percent,fontWeight=FontWeight.ExtraBold,color=MygsColors.Foreground,shadow=if(clock)CAPTION_SHADOW else null)
 val body:@Composable ()->Unit={
  // A step shows with a spinner and no percent text.
  if(s.busy)Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
   Spinner(with(androidx.compose.ui.platform.LocalDensity.current){sizes.label.toDp()},label.color)
   CoverText(s.label,label)
  } else {
   s.percent?.let{CoverText("$it%",percent)}
   CoverText(s.label,label)
  }
 }
 if(clock)Column(modifier,horizontalAlignment=Alignment.CenterHorizontally){body()} else CenterBadge(sizes,modifier,body)
}

/**
 * Where the game comes from: the store's mark at the bottom left, alone on the cover. A title from two or more stores has
 * up to two marks and "+N" on one dark ground, which holds them together.
 */
@Composable
private fun Origin(cache:ArtCache,post:(()->Unit)->Unit,t:Title,game:Game,sizes:CoverSizes,modifier:Modifier){
 val marks=coverMarks(t,game)
 val mark=sizes.pill*3/4
 Row(if(marks.ground)modifier.height(sizes.pill).coverPill(MARKS_GROUND).padding(horizontal=sizes.pill/8) else modifier,verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(4.dp)){
  // An extension's badge, once fetched (PNG or WebP; an SVG or a failed fetch stays null), stands where we have no logo.
  val badge=rememberBadge(cache,game,mark.value.toInt()*3,post)
  // A store keeps its colour while one of its copies is installed.
  marks.sources.forEach{source->
   SourceMark(source,Modifier.size(mark),badge.takeIf{source==game.source},sourceName(source),if(t.copies.size<2)game.installed else t.installedFrom(source),onCover=!marks.ground)
  }
  if(marks.more.isNotEmpty())CoverText(marks.more,tagText(sizes),Modifier.padding(end=4.dp))
 }
}
/** The ground under the marks of several stores, lighter than a tag's: the marks carry most of the contrast themselves. */
private const val MARKS_GROUND=0.55f
private fun Modifier.coverPill(strength:Float=0.78f)=clip(CircleShape).background(MygsColors.Background.copy(alpha=strength)).border(1.dp,MygsColors.Foreground.copy(alpha=0.14f),CircleShape)
private fun tagText(sizes:CoverSizes)=TextStyle(fontSize=sizes.tag,fontWeight=FontWeight.Bold,color=MygsColors.Foreground)

/** The playing light: a green dot that breathes, like a recording light. */
@Composable
fun LiveDot(size:Dp,modifier:Modifier=Modifier){
 val breath by if(LocalLightsStill.current)remember{mutableFloatStateOf(1f)} else rememberInfiniteTransition(label="live").animateFloat(1f,0.3f,infiniteRepeatable(tween(700,easing=FastOutSlowInEasing),RepeatMode.Reverse),label="live")
 // Read in the layer phase: the breathing does not recompose every frame.
 Box(modifier.size(size).graphicsLayer{alpha=breath}.clip(CircleShape).background(MygsColors.Ok))
}
