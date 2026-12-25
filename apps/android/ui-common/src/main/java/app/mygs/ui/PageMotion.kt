package app.mygs.ui

import androidx.compose.animation.AnimatedVisibilityScope
import androidx.compose.animation.EnterExitState
import androidx.compose.animation.core.Easing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer

/**
 * How a page enters and leaves: its fade in and out and its move, each in ms; the scale it grows from and to, and its
 * sideways shift as a share of its width (the new page from [enterShift], the old one to [exitShift]).
 */
data class PageMotion(val fadeIn:Int,val fadeOut:Int,val move:Int=0,val enterScale:Float=1f,val exitScale:Float=1f,val enterShift:Float=0f,val exitShift:Float=0f)

/**
 * Plays a page of an AnimatedContent (whose own transitions are None) through [scope]'s transition, with the
 * [motion] of the change now under way, read when the page enters or leaves. All in one graphics layer that
 * multiplies alpha into each draw (ModulateAlpha), read in the layer phase: no full-screen offscreen buffer per page
 * while it fades, and no recomposition per frame.
 */
@Composable
fun Modifier.pageMotion(scope:AnimatedVisibilityScope,motion:()->PageMotion,easing:Easing):Modifier {
 val t=scope.transition
 val m=motion()
 val alpha=t.animateFloat({tween(if(targetState==EnterExitState.PostExit)m.fadeOut else m.fadeIn,easing=easing)},label="page alpha"){if(it==EnterExitState.Visible)1f else 0f}
 val scale=t.animateFloat({tween(m.move,easing=easing)},label="page scale"){when(it){EnterExitState.PreEnter->m.enterScale;EnterExitState.Visible->1f;EnterExitState.PostExit->m.exitScale}}
 val shift=t.animateFloat({tween(m.move,easing=easing)},label="page shift"){when(it){EnterExitState.PreEnter->m.enterShift;EnterExitState.Visible->0f;EnterExitState.PostExit->m.exitShift}}
 return graphicsLayer{
  this.alpha=alpha.value;scaleX=scale.value;scaleY=scale.value;translationX=shift.value*size.width
  compositingStrategy=CompositingStrategy.ModulateAlpha
 }
}
