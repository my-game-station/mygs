package app.mygs.phone.play

import android.view.KeyEvent

/**
 * Which keys open and close the in-game panel, before the game or the panel gets them. Guide: a press shorter than
 * [LONG_MS] opens the panel, a longer one taps Guide to the game (decided on release); open, Guide closes it.
 * Start+Select opens it, and both are swallowed until both are up. The phone's Back opens and closes it. Every
 * other key, and these while the panel is open (but Guide and Back), passes ([Action.NONE]). The caller sets
 * [open] before each [key] and passes no repeats.
 */
class PanelOpen(private val now:()->Long) {
 enum class Action { NONE, OPEN, CLOSE, GUIDE_TO_GAME, SWALLOW }
 var open=false
 private class PadKeys {
  var guideAt=-1L
  var start=false
  var select=false
  var combo=false
 }
 private val pads=HashMap<Int,PadKeys>()

 fun key(code:Int,down:Boolean,deviceId:Int=0):Action=when(code){
  KeyEvent.KEYCODE_BUTTON_MODE->guide(pads.getOrPut(deviceId){PadKeys()},down)
  KeyEvent.KEYCODE_BACK->if(!down)Action.SWALLOW else if(open)Action.CLOSE else Action.OPEN
  KeyEvent.KEYCODE_BUTTON_START,KeyEvent.KEYCODE_BUTTON_SELECT->{
   val keys=pads.getOrPut(deviceId){PadKeys()}
   if(code==KeyEvent.KEYCODE_BUTTON_START)keys.start=down else keys.select=down
   when {
    keys.combo->{if(!keys.start&&!keys.select)keys.combo=false;Action.SWALLOW}
    down&&keys.start&&keys.select&&!open->{keys.combo=true;Action.OPEN}
    else->Action.NONE
   }
  }
  else->Action.NONE
 }

 private fun guide(keys:PadKeys,down:Boolean):Action {
  if(down){
   if(open){keys.guideAt=-1;return Action.CLOSE}
   keys.guideAt=now();return Action.SWALLOW
  }
  val at=keys.guideAt;keys.guideAt=-1
  return when {
   at<0->Action.SWALLOW
   now()-at>=LONG_MS->Action.GUIDE_TO_GAME
   else->Action.OPEN
  }
 }

 fun deviceRemoved(id:Int){pads.remove(id)}
 /** A new stream: nothing is held. */
 fun reset(){pads.clear()}

 companion object { const val LONG_MS=600L }
}
