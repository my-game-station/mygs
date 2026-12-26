package app.mygs.receiver.tv

import android.app.Activity
import android.graphics.drawable.AnimatedVectorDrawable
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.animation.PathInterpolator
import android.widget.FrameLayout
import app.mygs.core.start.StartLog
import app.mygs.receiver.R
import kotlin.math.roundToInt

/** Uses the starting window's drawable, with a platform vector animation over the icon. */
internal class LauncherStartOverlay(activity:Activity,reduced:Boolean):FrameLayout(activity){
 private val light=if(reduced)null else context.getDrawable(R.drawable.launcher_start_sweep) as AnimatedVectorDrawable
 private val mark=FrameLayout(context)
 init{
  isFocusable=false
  importantForAccessibility=View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
  setBackgroundResource(app.mygs.ui.R.color.start_ground)
  val density=resources.displayMetrics.density
  val markSize=(288*density).roundToInt()
  mark.setBackgroundResource(app.mygs.ui.R.drawable.start_mark)
  addView(mark,LayoutParams(markSize,markSize,Gravity.CENTER))
  if(light!=null){
   val side=(126*density).roundToInt()
   mark.addView(View(context).apply{background=light},LayoutParams(side,side,Gravity.CENTER).apply{
    // Half the symbol's bottom inset in start_mark (52dp): a layer inset moves the centre by half.
    bottomMargin=(26*density).roundToInt()
   })
  }
 }

 override fun onAttachedToWindow(){
  super.onAttachedToWindow()
  light?.start()
  StartLog.once("overlay-shown")
 }

 override fun onDetachedFromWindow(){
  light?.stop()
  super.onDetachedFromWindow()
 }

 fun fadeOut(reduced:Boolean,done:()->Unit){
  light?.stop()
  mark.animate().alpha(0f).setDuration(Motion.startFadeMs(reduced).toLong())
   .setInterpolator(PathInterpolator(Motion.START_X1,Motion.START_Y1,Motion.START_X2,Motion.START_Y2))
   .withLayer().withEndAction{(parent as? ViewGroup)?.removeView(this);done()}.start()
 }
}
