package app.mygs.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animate
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import app.mygs.core.stream.LaunchSteps

/** How long one step fills before the next one starts, the drill time of both apps. */
private const val STEP_MS=260

/** [host]'s launch as the bar and its line show it: steps the host has passed fill one after the other. With [reduced] motion the host's step at once. */
@Composable
fun rememberShownSteps(host:LaunchSteps,reduced:Boolean):LaunchSteps{
 val now by rememberUpdatedState(host)
 var step by remember{mutableStateOf(host.after(null))}
 val shown=if(reduced)host else host.shownAt(step)
 val behind=shown!==host
 // An animation as the wait: on the same clock as the segment that fills meanwhile.
 LaunchedEffect(step,behind){if(behind){animate(0f,1f,animationSpec=tween(STEP_MS)){_,_->};step=now.after(step)}}
 return shown
}

/** The status line beside the bar: a screen reader hears the host's step, not the walk to it. */
fun Modifier.saysStep(host:LaunchSteps?):Modifier=if(host==null)this else clearAndSetSemantics{contentDescription=tr(host.text)}

/** A step still to come: see-through white, seen over any game picture and still far from the current step's. */
const val STEP_AHEAD=0.4f
/** The colour of one segment of the launch bar. */
fun launchStepColor(step:LaunchSteps.Step)=when(step){
 LaunchSteps.Step.DONE->MygsColors.Accent
 LaunchSteps.Step.CURRENT->MygsColors.Foreground
 LaunchSteps.Step.PENDING->MygsColors.Foreground.copy(alpha=STEP_AHEAD)
}

/** A starting game's steps as one row of segments ([LaunchSteps.segments]), each filling from its start side as it is reached; the status line beside it says which. */
@Composable
fun LaunchStepBar(steps:List<LaunchSteps.Step>,reduced:Boolean,modifier:Modifier=Modifier){
 Row(modifier,horizontalArrangement=Arrangement.spacedBy(6.dp)){
  for(step in steps){
   val reached=step!=LaunchSteps.Step.PENDING
   val fill=remember{Animatable(0f)}
   LaunchedEffect(reached){if(reached)fill.animateTo(1f,tween(STEP_MS))}
   Box(Modifier.size(32.dp,4.dp).background(launchStepColor(LaunchSteps.Step.PENDING),RoundedCornerShape(2.dp)).drawBehind{
    val w=size.width*if(!reduced)fill.value else if(reached)1f else 0f
    if(w>0f)drawRoundRect(launchStepColor(step),Offset(if(layoutDirection==LayoutDirection.Rtl)size.width-w else 0f,0f),size.copy(width=w),CornerRadius(size.height/2))
   })
  }
 }
}
