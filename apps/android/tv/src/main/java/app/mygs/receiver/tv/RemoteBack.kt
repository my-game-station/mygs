package app.mygs.receiver.tv

import android.view.KeyEvent
import app.mygs.receiver.BuildConfig

/**
 * A keyboard's Escape is Back on every screen, so it closes one layer (a menu, a panel, the search) as Back and B do.
 * It goes straight to Back's handlers: sent on as a Back key, Compose would spend it as a focus exit. During a stream
 * it stays the game's own key. MyGS Launcher only: MyGS TV keeps its own keys.
 */
fun escapeIsBack(keyCode:Int,streaming:Boolean,launcher:Boolean=BuildConfig.LAUNCHER)=launcher&&keyCode==KeyEvent.KEYCODE_ESCAPE&&!streaming

/**
 * The remote's Back while the overlay is closed during a stream: the stream takes its press and opens the overlay on
 * the release. Left to Android, Compose turns the press into a focus exit while anything holds focus (the soft
 * keyboard's hidden field after the overlay closed), the activity never sees the press, and its release opens nothing:
 * the first Back did nothing and the second opened the overlay. With the overlay open, Back stays with its own
 * handlers (a choice list, the Advanced page, closing).
 */
class RemoteBack {
 enum class Action { OPEN, SWALLOW, PASS }
 /** Back went down with the overlay closed and is not yet released. */
 private var held=false
 /** A Back event; [closed] when the overlay could open now (a stream, no overlay, no prompt). */
 fun key(down:Boolean,repeat:Int,canceled:Boolean,closed:Boolean):Action {
  if(down){
   if(repeat==0)held=closed
   return if(held)Action.SWALLOW else Action.PASS
  }
  val was=held;held=false
  return when{!was->Action.PASS;canceled||!closed->Action.SWALLOW;else->Action.OPEN}
 }
 /** The stream stopped or the window lost focus: nothing is held. */
 fun reset(){held=false}
}
