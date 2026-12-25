package app.mygs.receiver.tv

import android.view.KeyEvent
import app.mygs.core.library.MainAction
import app.mygs.receiver.BuildConfig

/** Where focus is on the TV Shelf: a cover in the row, or the game view (its buttons and the details below them). */
enum class ShelfZone{COVER,DETAILS}
/** Whether the owner has opened the selected game: its buttons and details, not its cover alone. */
internal fun opensGame(zone:ShelfZone)=zone==ShelfZone.DETAILS

enum class ShelfInput{A,B,UP,DOWN,Y}

sealed interface ShelfMove{
 data class Focus(val zone:ShelfZone):ShelfMove
 /** Run the focused cover's main action (Wake, Play, Resume or Install). */
 object RunMain:ShelfMove
 /** No main action: the caller plays the error cue and opens the game view on its buttons. */
 object Error:ShelfMove
 /** Y on a cover or in its game view opens More. */
 object Menu:ShelfMove
 /** Up from a cover: the active tab, by its requester; a spatial search would land on the tab above the cover. */
 object Tabs:ShelfMove
 /** Not the Shelf's key here: normal focus movement handles it. */
 object Pass:ShelfMove
 object Consume:ShelfMove
}

/** [onButtons]: focus is on the game view's buttons, its top, where Up goes back to the cover. */
fun shelfKey(zone:ShelfZone,key:ShelfInput,hasMain:Boolean,onButtons:Boolean):ShelfMove=when(zone){
 ShelfZone.COVER->when(key){
  ShelfInput.A->if(hasMain)ShelfMove.RunMain else ShelfMove.Error
  // One move into the game view, its main button focused.
  ShelfInput.DOWN->ShelfMove.Focus(ShelfZone.DETAILS)
  ShelfInput.UP->ShelfMove.Tabs
  ShelfInput.Y->ShelfMove.Menu
  else->ShelfMove.Pass
 }
 ShelfZone.DETAILS->when{
  key==ShelfInput.Y->ShelfMove.Menu
  key==ShelfInput.B||(key==ShelfInput.UP&&onButtons)->ShelfMove.Focus(ShelfZone.COVER)
  else->ShelfMove.Pass
 }
}

/** Consume Y and X before they can reach a focused clickable or Android's fallback. */
internal fun shelfFaceKey(zone:ShelfZone,code:Int,action:Int,repeat:Int,launcher:Boolean,menuAllowed:Boolean=true):ShelfMove {
 if(!launcher)return ShelfMove.Pass
 return when(code){
  KeyEvent.KEYCODE_BUTTON_Y->if(menuAllowed&&action==KeyEvent.ACTION_DOWN&&repeat==0)shelfKey(zone,ShelfInput.Y,true,false) else ShelfMove.Consume
  KeyEvent.KEYCODE_BUTTON_X->ShelfMove.Consume
  else->ShelfMove.Pass
 }
}

enum class CoverA{RUN,OPEN,NONE}
/** A on a cover: wake its host or play it; a game that is not installed opens its game view instead (never an install). */
fun coverA(main:MainAction,wake:Boolean):CoverA=when{
 wake->CoverA.RUN
 main==MainAction.PLAY||main==MainAction.RESUME->CoverA.RUN
 main==MainAction.INSTALL->CoverA.OPEN
 else->CoverA.NONE
}

/**
 * Whether the main button is drawn armed (grown and tinted) while a cover has focus. MyGS TV only: in MyGS Launcher it
 * read as focused beside the lifted cover, and a wrong guess there launches a game, so Play rests like its neighbours.
 */
fun shelfArmed(zone:ShelfZone,launcher:Boolean=BuildConfig.LAUNCHER)=!launcher&&zone==ShelfZone.COVER
