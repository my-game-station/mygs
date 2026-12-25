package app.mygs.phone

import android.os.SystemClock
import android.view.KeyEvent
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalInputModeManager
import app.mygs.ui.Cue
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** The item a controller starts on: a screen's, or an open sheet's ([sheet]), which comes first. [focus] is true when it took focus. */
class Entry(val sheet:Boolean,val focus:()->Boolean)

/** The entry the root rule focuses: the newest open sheet's, else the newest screen's. */
fun entryOf(entries:List<Entry>):Entry? = entries.lastOrNull{it.sheet}?:entries.lastOrNull()

private val ENTRY_KEYS=setOf(KeyEvent.KEYCODE_DPAD_UP,KeyEvent.KEYCODE_DPAD_DOWN,KeyEvent.KEYCODE_DPAD_LEFT,KeyEvent.KEYCODE_DPAD_RIGHT,KeyEvent.KEYCODE_BUTTON_A)

/**
 * The root rule: a direction or A pressed while nothing on the screen is focused (the phone starts in touch mode)
 * focuses the screen's entry item instead of moving or activating anything.
 */
fun entersFirst(code:Int,down:Boolean,repeat:Int,focused:Boolean)=down&&repeat==0&&!focused&&code in ENTRY_KEYS

private val PASS_KEYS=setOf(KeyEvent.KEYCODE_BUTTON_L1,KeyEvent.KEYCODE_BUTTON_R1,KeyEvent.KEYCODE_BUTTON_L2,KeyEvent.KEYCODE_BUTTON_R2,KeyEvent.KEYCODE_BUTTON_X,KeyEvent.KEYCODE_BUTTON_Y,KeyEvent.KEYCODE_BUTTON_SELECT)

/** LB/RB, LT/RT, X, Y and Select with nothing focused: the entry item takes focus and the button then acts there, since an unfocused screen gets no keys. */
fun entersThenActs(code:Int,down:Boolean,repeat:Int,focused:Boolean)=down&&repeat==0&&!focused&&code in PASS_KEYS

/** What a Back press closes in the in-game panel and on the joined screen, innermost first; [OPEN] opens the join sheet. */
enum class Closes{LIST,CONTROLLERS,QUESTION,ADVANCED,SHEET,OPEN}

/** The in-game panel: an open list, then the controller sheet, then a Leave question, then the Advanced page (back to its row), then the panel. */
fun panelBack(listOpen:Boolean,controllers:Boolean,sure:Boolean,advanced:Boolean=false)=when{listOpen->Closes.LIST;controllers->Closes.CONTROLLERS;sure->Closes.QUESTION;advanced->Closes.ADVANCED;else->Closes.SHEET}

/** Joined: the Leave question, then the sheet; with nothing open Back opens the sheet. */
fun joinBack(sure:Boolean,menu:Boolean)=when{sure->Closes.QUESTION;menu->Closes.SHEET;else->Closes.OPEN}


/**
 * A confirm's first focus: on the action, so A approves and B cancels, except for
 * the ones that delete this phone's data, which open on Cancel as on the desktop, and the ones that close a game
 * (Close game and the take-over that closes another game), which open on Not now as on the TV.
 */
enum class Confirm(val onAction:Boolean){
 LEAVE_MYGS(true),CLOSE_GAME(false),LEAVE_JOIN(true),SAVE_CHANGES(true),REMOVE_DEVICE(false),DELETE_CONTROLLER(false),TAKE_OVER(false)
}

/** Focus to this requester; false when it has no item to focus yet. */
fun FocusRequester.tryFocus():Boolean=runCatching{requestFocus(FocusDirection.Enter)}.getOrDefault(false)

/**
 * Focus for [req] when the screen or sheet opens, asked again until it lands ([settle]); keyboard mode only, or
 * [always]. It is also the entry the root rule focuses ([entersFirst]). [key] asks again when it changes; [late]
 * (content that loads later) asks again too, but only if no direction moved focus since [key] last changed.
 */
@Composable
fun EntryFocus(req:FocusRequester,sheet:Boolean=false,key:Any?=Unit,always:Boolean=false,late:Any?=Unit)=EntryFocus(sheet,key,always,late){req.tryFocus()}

@Composable
fun EntryFocus(sheet:Boolean=false,key:Any?=Unit,always:Boolean=false,late:Any?=Unit,focus:()->Boolean){
 val app=LocalPhone.current
 val now by rememberUpdatedState(focus)
 val entry=remember{Entry(sheet){now()}}
 DisposableEffect(entry){app.entries+=entry;onDispose{app.entries-=entry}}
 val keyboard=LocalInputModeManager.current.inputMode==InputMode.Keyboard
 val since=remember(key){SystemClock.uptimeMillis()}
 LaunchedEffect(key,late){if(keyboard||always)app.settle(sheet,since){now()}}
}

private const val ENTRY_NS=600_000_000L
/**
 * Asks [focus] for 600 ms, as the TV's remembered: the first frames can come before the item is placed or the window
 * has focus. It stops once a direction key moved focus after [opened], and a screen's ask waits while a sheet or the top bar holds it.
 */
suspend fun PhoneApp.settle(sheet:Boolean,opened:Long=SystemClock.uptimeMillis(),focus:()->Boolean){
 val start=withFrameNanos{it}
 // On the frames' own clock, as the page before fades out: once that is gone, focus nobody took falls back to the top bar.
 do{
  if(lastMoveAt>opened)return
  if(sheet||nav.sheets==0&&!nav.inTabs)focus()
 }while(withFrameNanos{it}-start<ENTRY_NS)
}

/**
 * A sheet's rows: Up on the first and Down on the last scroll the rest into view (a title, a long text, the Stats
 * figures) instead of doing nothing, as the TV's side panel (tv SidePanel.kt).
 */
@Composable
fun Modifier.sheetScroll(scroll:ScrollState):Modifier {
 val scope=rememberCoroutineScope();val focusManager=LocalFocusManager.current
 return onKeyEvent{e->
  val dir=when(e.key){Key.DirectionUp->FocusDirection.Up;Key.DirectionDown->FocusDirection.Down;else->return@onKeyEvent false}
  if(e.type==KeyEventType.KeyDown&&!focusManager.moveFocus(dir))scope.launch{scroll.animateScrollTo(if(dir==FocusDirection.Up)0 else scroll.maxValue)}
  true
 }.verticalScroll(scroll)
}

/**
 * A dialog's keys (it has its own window, so the root's do not reach it): B cancels with the back cue, a direction
 * cues its focus move, the shoulders, triggers, X and Y do nothing.
 */
@Composable
fun Modifier.dialogKeys(cancel:()->Unit):Modifier {
 val app=LocalPhone.current
 val now by rememberUpdatedState(cancel)
 return onPreviewKeyEvent{e->
   val down=e.type==KeyEventType.KeyDown
   when(e.key){
    Key.DirectionUp,Key.DirectionDown,Key.DirectionLeft,Key.DirectionRight->{if(down)app.lastMoveAt=SystemClock.uptimeMillis();false}
    Key.ButtonB->{if(!down){app.cue(Cue.BACK);now()};true}
    Key.ButtonL1,Key.ButtonR1,Key.ButtonL2,Key.ButtonR2,Key.ButtonX,Key.ButtonY->true
    else->false
   }
  }
}

/** A dialog's first focus: asked until it lands (its window gains focus a few frames after it opens), unless a direction moved it first. */
@Composable
fun DialogFocus(req:FocusRequester){
 val app=LocalPhone.current
 LaunchedEffect(Unit){
  val opened=SystemClock.uptimeMillis()
  repeat(10){if(app.lastMoveAt>opened)return@LaunchedEffect;req.tryFocus();delay(30)}
 }
}
