package app.mygs.ui

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.unit.LayoutDirection
import app.mygs.core.library.LibraryModel

/** One run of the piece through a bar whose value nobody knows, and the piece's share of the track (docs/design.md, Motion). */
private const val RUN_MS=1300
private const val PIECE=0.3f
private const val STILL_PIECES=8

/** Where the piece is at [phase] (0 to 1) of its run, from the start side, cut at both ends of the track. */
internal fun runningPiece(phase:Float):ClosedFloatingPointRange<Float>{
 val from=phase*(1+PIECE)-PIECE
 return from.coerceIn(0f,1f)..(from+PIECE).coerceIn(0f,1f)
}
/** With reduced motion: even pieces from end to end, each half of its part and centred in it. */
internal fun stillPieces():List<ClosedFloatingPointRange<Float>> = (0 until STILL_PIECES).map{(it+0.25f)/STILL_PIECES..(it+0.75f)/STILL_PIECES}

/**
 * A job's bar in the size of [modifier]. [fraction] glides from one reading to the next over [ms] ([jobGlide]), the first one
 * from 0. Without one it never shows a share: a piece runs through the [track] while the job is [running], else the track is empty.
 */
@Composable
fun ProgressLine(fraction:Float?,running:Boolean,ink:Color,track:Color,modifier:Modifier,ms:Int=LibraryModel.ACTIVE_POLL_MS.toInt()){
 val glide=jobGlide(fraction?:0f,ms)
 val draw:DrawScope.()->Unit=when{
  fraction!=null->{{drawStartFill(ink,glide.value)}}
  !running||LocalLightsStill.current->{{}}
  LocalControls.current.reduced()->{{stillPieces().forEach{drawPiece(ink,it)}}}
  else->{
   val phase=rememberInfiniteTransition(label="bar").animateFloat(0f,1f,infiniteRepeatable(tween(RUN_MS,easing=LinearEasing)),label="bar")
   ;{drawPiece(ink,runningPiece(phase.value))}
  }
 }
 // Read in the draw phase: a run repeats the drawing only.
 Box(modifier.fillMaxWidth().background(track).drawWithContent{draw()})
}

/** Fills [fraction] of the width from the start edge (the right one in Arabic). */
private fun DrawScope.drawStartFill(ink:Color,fraction:Float){
 val w=size.width*fraction
 drawRect(ink,topLeft=Offset(if(layoutDirection==LayoutDirection.Rtl)size.width-w else 0f,0f),size=Size(w,size.height))
}
private fun DrawScope.drawPiece(ink:Color,part:ClosedFloatingPointRange<Float>){
 val from=if(layoutDirection==LayoutDirection.Rtl)1f-part.endInclusive else part.start
 val r=size.height/2
 drawRoundRect(ink,Offset(from*size.width,0f),Size((part.endInclusive-part.start)*size.width,size.height),CornerRadius(r,r))
}
