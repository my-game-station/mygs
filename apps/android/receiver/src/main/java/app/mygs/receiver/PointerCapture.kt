package app.mygs.receiver
import android.view.MotionEvent
import android.view.View
/** Locks an attached mouse to the stream view for raw motion, or lets it go. Refused or unsupported, the ordinary pointer path keeps working. */
object PointerCapture {
 fun set(view:View,on:Boolean,motion:(MotionEvent)->Boolean){
  if(on){
   view.isFocusable=true
   view.setOnCapturedPointerListener{_,e->motion(e)}
   view.requestFocus();view.requestPointerCapture()
  }else{
   if(view.hasPointerCapture())view.releasePointerCapture()
   view.setOnCapturedPointerListener(null)
  }
 }
}
