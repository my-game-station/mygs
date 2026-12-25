package app.mygs.phone.game

import app.mygs.phone.sheetScroll
import app.mygs.phone.EntryFocus
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import app.mygs.core.virtual.VirtualController
import app.mygs.core.virtual.defaults
import app.mygs.core.virtual.gameDefaultFor
import app.mygs.core.library.Title
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.RightSheet
import app.mygs.phone.SheetRow
import app.mygs.ui.MygsColors
import app.mygs.ui.Cue
import app.mygs.ui.R
import app.mygs.phone.SheetTitle

/** One entry of the game's controller list; a disabled one says why in [note]. */
data class Pick(val vc:VirtualController,val enabled:Boolean,val note:String?)

const val KEYBOARD_NOTE="Keyboard and mouse are not available on this host"

/**
 * The game's controller choices: the ready-made ones first, then the owner's in their stored order.
 * A layout with keyboard or mouse controls is shown but cannot be chosen when the host does not take
 * keyboard and mouse ([keyboardAllowed]): sending them would make it drop all screen input.
 */
fun pickerChoices(all:List<VirtualController>,keyboardAllowed:Boolean):List<Pick> {
 val ready=defaults().map{it.id}
 return all.sortedBy{ready.indexOf(it.id).let{i->if(i<0)ready.size else i}}.map{vc->
  val ok=keyboardAllowed||!vc.hasKeyboardOrMouse()
  Pick(vc,ok,if(ok)null else KEYBOARD_NOTE)
 }
}

private val PLAYSTATION=Regex("ps\\d|psx|psp|kytyps5|rpcs3|pcsx2|ppsspp|duckstation|shadps")

/**
 * The ready-made controller for a game the owner has not chosen one for: PlayStation 5 when its
 * source names a PlayStation emulator (ps5, kytyps5, ppsspp, rpcs3, ...), else Xbox.
 */
fun fallbackController(source:String):String =
 if(PLAYSTATION.containsMatchIn(source.lowercase().filter{it.isLetterOrDigit()}))"default-ps5" else "default-xbox"

/** The game's default controller: the owner's choice while it exists ([gameDefaultFor]), else [fallbackController]. */
fun defaultController(app:PhoneApp,title:Title,source:String):VirtualController {
 val all=app.virtuals.all()
 val id=gameDefaultFor(app.virtuals,title)?:fallbackController(source)
 return all.firstOrNull{it.id==id}?:all.first()
}

/** One controller's note in the list while a game plays: another kind arrives at the host as a new controller. */
fun reconnectNote(current:VirtualController,vc:VirtualController)=if(vc.kind!=current.kind)RECONNECT_NOTE else null
const val RECONNECT_NOTE="Reconnects the controller"

/**
 * The controller list as a sheet: a tap or A runs [choose] (the game page sets the game's default and closes it).
 * In the in-game panel [keyboardAllowed] is the running stream's, [playing] marks the rows of another kind with
 * [RECONNECT_NOTE], and [close] closes it.
 */
@Composable
fun ControllerSheet(app:PhoneApp,current:VirtualController,keyboardAllowed:Boolean=true,playing:Boolean=false,close:()->Unit={app.nav.gameSheet=null},choose:(VirtualController)->Unit){
 // shortcut: on the game page the model keeps no host input capabilities, so keyboard layouts stay allowed there; the in-game panel passes the stream's.
 val picks=remember(keyboardAllowed){pickerChoices(app.virtuals.all(),keyboardAllowed)}
 // Focus opens on the current controller, else the first.
 val first=remember{FocusRequester()}
 EntryFocus(first,sheet=true,always=true)
 val at=picks.indexOfFirst{it.vc.id==current.id}.coerceAtLeast(0)
 RightSheet({close()},title="Controller"){
  Column(Modifier.fillMaxSize().sheetScroll(rememberScrollState()).padding(12.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
   SheetTitle("Controller",Modifier.padding(start=8.dp,bottom=4.dp))
   picks.forEachIndexed{i,p->
    SheetRow(p.vc.name,if(p.enabled)({choose(p.vc)}) else null,if(i==at)Modifier.focusRequester(first) else Modifier,
     ink=if(p.enabled)MygsColors.Foreground else MygsColors.Muted){
     if(playing)reconnectNote(current,p.vc)?.let{BasicText(it,style=Phone.Hint)}
     if(p.vc.id==current.id)Image(painterResource(R.drawable.ic_check),null,Modifier.size(16.dp),colorFilter=ColorFilter.tint(MygsColors.Accent))
    }
   }
   // The reason a row cannot be chosen, once, as a hint under the list.
   picks.firstNotNullOfOrNull{it.note}?.let{BasicText(it,style=Phone.Hint,modifier=Modifier.padding(start=8.dp,top=6.dp))}
  }
 }
}
