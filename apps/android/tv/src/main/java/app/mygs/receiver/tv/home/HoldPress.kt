package app.mygs.receiver.tv

import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import app.mygs.ui.Cue

/** What a confirm key's release does: nothing (a release whose press this item never saw), a click, or a hold. */
enum class Press { NONE, CLICK, HOLD }

/**
 * A tile's press: a key held to the hold threshold is a hold as it is reached, while still
 * held, so the tile's menu opens under the finger. That press is then spent: its further repeats and its release do
 * nothing, here or (through the menu's own guard, [AnchoredMenu]) in the menu. A short press clicks on release; a press
 * whose threshold passed with no repeat (a remote that does not repeat) is a hold on release. A release whose press
 * started elsewhere does nothing.
 */
class HoldPress(private val timeout:Long){
 private var downAt=-1L
 /** A touch or mouse long press waiting for its release. */
 var touchHeld=false
 /**
  * A key went down. True once, when this press becomes a hold: Android's first repeat comes at the long-press timeout,
  * and its long-press flag marks a hold even when the times do not (an injected long press sends one eventTime).
  */
 fun down(time:Long,repeat:Int,longPress:Boolean=false):Boolean{
  if(repeat==0)downAt=time
  if(downAt<0||(repeat==0&&!longPress))return false
  downAt=-1L
  return true
 }
 fun up(time:Long):Press{val at=downAt;downAt=-1L;return if(at<0)Press.NONE else if(time-at>=timeout)Press.HOLD else Press.CLICK}
 fun cancel(){downAt=-1L;touchHeld=false}
 /** The pointer lifted: true once after a touch long press. */
 fun released():Boolean{val h=touchHeld;touchHeld=false;return h}
}

internal fun confirmKey(k:Key)=k==Key.DirectionCenter||k==Key.Enter||k==Key.NumPadEnter||k==Key.ButtonA

@Composable
fun rememberHoldPress()=remember{HoldPress(android.view.ViewConfiguration.getLongPressTimeout().toLong())}

/**
 * Puts a tile's confirm keys (the remote's centre, Enter, A) through [press]: a short press runs [onClick] on release, a
 * long one [onHold] as soon as it is one. Touch and the mouse: pass `{press.touchHeld=true}` as the tile's long click; [onHold] runs
 * when the pointer lifts. Put it before the tile's [tvFocus] so its own click and long click never see these keys.
 */
fun Modifier.holdPress(press:HoldPress,cue:(Cue)->Unit,onClick:()->Unit,onHold:()->Unit)=
 onFocusChanged{if(!it.hasFocus)press.cancel()}
 .onPreviewKeyEvent{e->
  if(!confirmKey(e.key))return@onPreviewKeyEvent false
  val n=e.nativeKeyEvent
  when(e.type){
   KeyEventType.KeyDown->if(press.down(n.eventTime,n.repeatCount,n.flags and android.view.KeyEvent.FLAG_LONG_PRESS!=0)){cue(Cue.CONFIRM);onHold()}
   KeyEventType.KeyUp->when(press.up(n.eventTime)){
    Press.CLICK->{cue(Cue.CONFIRM);onClick()}
    Press.HOLD->{cue(Cue.CONFIRM);onHold()}
    Press.NONE->{}
   }
  }
  true
 }
 .pointerInput(press){
  awaitPointerEventScope{
   while(true){
    val e=awaitPointerEvent(PointerEventPass.Initial)
    if(e.type==PointerEventType.Press)press.touchHeld=false
    else if(e.type==PointerEventType.Release&&e.changes.none{it.pressed}&&press.released())onHold()
   }
  }
 }
