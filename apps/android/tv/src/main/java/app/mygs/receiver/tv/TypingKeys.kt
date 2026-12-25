package app.mygs.receiver.tv

import android.view.KeyEvent
import app.mygs.receiver.PadBit

/**
 * A controller's key while the soft keyboard is open over the stream ([app.mygs.core.stream.StreamPlayer.typing]): the
 * game gets nothing, the d-pad moves on the keyboard, A presses its key, B closes it, Guide still opens the overlay
 * ([TvPlayer] decides that first). Android would turn A and B into DPAD_CENTER and Back only for some controllers
 * (not for keys from the virtual device -1), so the app does it for every controller and consumes A and B itself.
 */
object TypingKeys {
 enum class Route{
  /** Left unhandled: the keyboard moves with it, as a remote's d-pad key. */
  PASS,
  /** A: the keyboard's focused key is pressed (DPAD_CENTER to this window). */
  PRESS,
  /** B: the keyboard closes and the controller goes back to the game. */
  CLOSE,
  /** Any other button: nobody gets it. */
  NOTHING,
 }
 /** A controller key with canonical [bit] and key [code]. */
 fun route(bit:Int,code:Int):Route=when{
  // A d-pad key, also the DPAD_CENTER the app sends for A, goes on as it is.
  code in KeyEvent.KEYCODE_DPAD_UP..KeyEvent.KEYCODE_DPAD_CENTER->Route.PASS
  bit==PadBit.SOUTH->Route.PRESS
  bit==PadBit.EAST->Route.CLOSE
  else->Route.NOTHING
 }
 /** Select + Y held for one second opens the keyboard, as Select + Start opens the overlay. */
 const val COMBO=1 shl PadBit.SELECT or (1 shl PadBit.NORTH)
}

/** A hold shortcut: [mask] all held starts the one-second wait ([update] true), letting one go cancels it ([update] false). */
class ComboHold(private val mask:Int){
 private var held=false
 /** [holds] says whether one controller holds all of the given buttons. Null: no change. */
 fun update(holds:(Int)->Boolean):Boolean?{val now=holds(mask);if(now==held)return null;held=now;return now}
 /** At the end of the wait: still held. */
 fun due(holds:(Int)->Boolean)=holds(mask)
 fun reset(){held=false}
}
