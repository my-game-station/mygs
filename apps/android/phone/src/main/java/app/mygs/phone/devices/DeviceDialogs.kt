package app.mygs.phone.devices

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mygs.core.group.Member
import app.mygs.core.group.NearbyRow
import app.mygs.core.group.endpointAddress
import app.mygs.core.library.Filters
import app.mygs.core.library.HostStatus
import app.mygs.core.library.HostView
import app.mygs.core.library.hostLine
import app.mygs.core.library.libraryFilters
import app.mygs.core.library.trustState
import app.mygs.phone.Answer
import app.mygs.phone.Buttons
import app.mygs.phone.DIALOG_BUTTON
import app.mygs.phone.DialogButton
import app.mygs.phone.DialogFocus
import app.mygs.phone.Field
import app.mygs.phone.LocalPhone
import app.mygs.phone.MygsDialog
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.Route
import app.mygs.phone.dialogInside
import app.mygs.phone.phoneFocus
import app.mygs.ui.BasicText
import app.mygs.ui.ConnectionTestRows
import app.mygs.ui.Cue
import app.mygs.ui.MygsColors
import app.mygs.ui.group.ChoicesDialog
import app.mygs.ui.group.DigitsCard
import app.mygs.ui.group.GroupNameField
import app.mygs.ui.group.NearbyList
import app.mygs.ui.group.choiceCircle
import app.mygs.ui.group.countdown
import app.mygs.ui.group.kindWord
import app.mygs.ui.group.nearbyItems
import app.mygs.ui.tr

/** More, from the top bar or this device's card: its name, the group's name, and leaving the group. */
@Composable
internal fun MoreMenu(group:String?,close:()->Unit,renameDevice:()->Unit,renameGroup:()->Unit,leave:()->Unit){
 val first=remember{FocusRequester()}
 DialogFocus(first)
 MygsDialog(close,menu=true){
  MenuRow("Rename this device",Modifier.focusRequester(first),onClick=renameDevice)
  if(group!=null){
   MenuRow("Rename group",Modifier,onClick=renameGroup)
   MenuRow("Leave group",Modifier,MygsColors.Danger,onClick=leave)
  }
 }
}

/** What Rename names: this device, or the group. */
internal sealed interface Rename {
 val initial:String
 data class Device(override val initial:String):Rename
 data class Group(override val initial:String):Rename
}

/**
 * A request: the three circles and Reject; the first circle takes focus, Back closes it and leaves the request.
 * [firstModifier] goes on the first circle (the debug look harness shows it focused under touch).
 */
@Composable
internal fun RequestDialog(title:String,line:String?,choices:List<Int>,request:String,close:()->Unit,pick:(Int?)->Unit,firstModifier:Modifier=Modifier,secondsLeft:Int=0){
 val app=LocalPhone.current
 val first=remember(request){FocusRequester()}
 DialogFocus(first)
 MygsDialog(close){
  ChoicesDialog(title,line,choices,{if(it!=null)app.cue(Cue.CONFIRM);pick(it)},{label,click->
   DialogButton(label,Answer.PLAIN,Modifier.width(DIALOG_BUTTON),Cue.BACK,click)
  },Modifier.fillMaxWidth(),{i,_->if(i==0)Modifier.focusRequester(first).then(firstModifier) else Modifier},16.dp,Phone.ScreenTitle,
   choiceCircle(dialogInside(androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp.dp))){if(secondsLeft>0)BasicText(countdown(secondsLeft),style=Phone.Caption.copy(textAlign=TextAlign.Center))}
 }
}

/** This device's ask: its circle, the pick line, the time left and Cancel, which takes focus. */
@Composable
internal fun AskingDialog(digits:Int,to:String,secondsLeft:Int,cancel:()->Unit){
 val focus=remember{FocusRequester()}
 DialogFocus(focus)
 MygsDialog(cancel){
  DigitsCard(digits,to,secondsLeft)
  DialogButton("Cancel",Answer.PLAIN,Modifier.width(DIALOG_BUTTON).focusRequester(focus),Cue.BACK,cancel)
 }
}

/** The approver names the new group before the circles; Continue takes focus and needs a name. */
@Composable
internal fun NameGroupDialog(name:String,change:(String)->Unit,close:()->Unit,next:()->Unit){
 val focus=remember{FocusRequester()}
 DialogFocus(focus)
 MygsDialog(close){
  BasicText("Name the group",style=Phone.ScreenTitle.copy(textAlign=TextAlign.Center))
  GroupNameField(name,change,Modifier.fillMaxWidth())
  DialogButton("Continue",Answer.MAIN,Modifier.width(DIALOG_BUTTON).focusRequester(focus)){if(name.isNotBlank())next()}
 }
}

@Composable
internal fun RemovedDialog(ok:()->Unit)=MygsDialog(ok){
 BasicText("Removed from the group",style=Phone.ScreenTitle.copy(textAlign=TextAlign.Center))
 DialogButton("OK",Answer.MAIN,Modifier.width(DIALOG_BUTTON),onClick=ok)
}

/** Add device: "Looking nearby", the alone devices nearby as full-width rows (the first takes focus), then Close. */
@Composable
internal fun AddDialog(nearby:List<NearbyRow>,close:()->Unit,ask:(String)->Unit){
 val first=remember{FocusRequester()}
 DialogFocus(first)
 MygsDialog(close){
  BasicText("Add device",style=Phone.ScreenTitle.copy(textAlign=TextAlign.Center))
  BasicText("Looking nearby",style=Phone.Row.copy(color=MygsColors.Muted))
  val firstId=nearbyItems(nearby,member=true).firstOrNull()?.id
  NearbyList(nearby,member=true){n->
   Box(Modifier.then(if(n.id==firstId)Modifier.focusRequester(first) else Modifier).fillMaxWidth().height(Phone.RowHeight).phoneFocus({ask(n.id)},grow=0.02f)
    .clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).padding(horizontal=12.dp),contentAlignment=Alignment.Center){
    BasicText(n.title,style=Phone.ScreenTitle,maxLines=1,overflow=TextOverflow.Ellipsis)
   }
  }
  DialogButton("Close",Answer.PLAIN,Modifier.width(DIALOG_BUTTON).then(if(firstId==null)Modifier.focusRequester(first) else Modifier),Cue.BACK,close)
 }
}

/** A member's menu, a centred dialog: Wake, Browse games and Check now for a host, its details small and muted, and Remove from group. */
@Composable
internal fun MemberMenu(app:PhoneApp,m:Member,v:HostView?,now:Long,remove:()->Unit){
 val first=remember{FocusRequester()}
 DialogFocus(first)
 val state=if(v!=null)trustState(v,app.model.lastContact[m.id]?:0,now) else if(m.online)"Online" else "Offline"
 MygsDialog({app.nav.hostSheet=null},menu=true){
  BasicText(m.name,style=Phone.ScreenTitle.copy(textAlign=TextAlign.Center),maxLines=1,overflow=TextOverflow.Ellipsis)
  Row(Modifier.semantics(mergeDescendants=true){contentDescription=tr(state)},verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
   Box(Modifier.size(8.dp).clip(CircleShape).background(stateColor(state)))
   BasicText(listOf(state,v?.let(::hostLine)?:kindWord(m.kind)).distinct().joinToString(" · "),style=Phone.Caption,maxLines=1,overflow=TextOverflow.Ellipsis)
  }
  val wake=v?.status==HostStatus.OFFLINE&&app.model.canWake(m.id)
  if(wake){
   MenuRow("Wake",Modifier.focusRequester(first)){app.model.wakeHost(m.id)}
   app.model.wakeStatus[m.id]?.let{BasicText(it,style=Phone.Caption)}
  }
  if(v!=null){
   MenuRow("Browse games",if(wake)Modifier else Modifier.focusRequester(first)){libraryFilters=Filters(host=m.id);app.go(Route.Library)}
   MenuRow("Check now",Modifier){app.group.refresh();app.model.refresh()}
   if(v.status==HostStatus.ONLINE)ConnectionTestRows(v.host,app.settings)
   v.host.quiet?.let{Detail("Quiet mode while streaming",if(it)"On" else "Off")}
   if(v.host.address.isNotEmpty())Detail("Address",endpointAddress(v.host.address))
  }
  MenuRow("Remove from group",if(v==null)Modifier.focusRequester(first) else Modifier,MygsColors.Danger,onClick=remove)
 }
}

/** A menu's row: full width, 44 high, its label centred. */
@Composable
private fun MenuRow(label:String,modifier:Modifier,ink:Color=MygsColors.Foreground,onClick:()->Unit)=
 Box(modifier.fillMaxWidth().height(Phone.RowHeight).phoneFocus(onClick,grow=0.02f).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).padding(horizontal=12.dp),contentAlignment=Alignment.Center){
  BasicText(label,style=Phone.Button.copy(color=ink),maxLines=1,overflow=TextOverflow.Ellipsis)
 }

/** A detail in a menu: one small muted line. */
@Composable
private fun Detail(label:String,value:String)=BasicText("${tr(label)} · $value",style=Phone.Caption,maxLines=1,overflow=TextOverflow.Ellipsis)

/** Why an ask was refused, with Close. */
@Composable
internal fun RefusedDialog(line:String,close:()->Unit){
 val focus=remember{FocusRequester()}
 DialogFocus(focus)
 MygsDialog(close){
  BasicText(line,style=Phone.ScreenTitle.copy(textAlign=TextAlign.Center),maxLines=2,overflow=TextOverflow.Ellipsis)
  DialogButton("Close",Answer.PLAIN,Modifier.width(DIALOG_BUTTON).focusRequester(focus),Cue.BACK,close)
 }
}

@Composable
internal fun RenameDialog(r:Rename,close:()->Unit,save:(String)->Unit){
 var text by remember{mutableStateOf(r.initial)}
 val name=text.filter{!it.isISOControl()}.trim().take(40).ifEmpty{null}
 val done={name?.let{save(it);close()}}
 MygsDialog(close){
  BasicText(if(r is Rename.Group)"Rename group" else "Rename this device",style=Phone.ScreenTitle.copy(textAlign=TextAlign.Center))
  Field(text,{text=it.take(40)},"Name",Modifier.fillMaxWidth(),autoFocus=true,done={done()})
  Buttons{
   DialogButton("Cancel",Answer.PLAIN,Modifier.width(DIALOG_BUTTON),Cue.BACK){close()}
   DialogButton("Save",if(name!=null)Answer.MAIN else Answer.OFF,Modifier.width(DIALOG_BUTTON)){done()}
  }
 }
}

/** Remove and Leave lose a pairing: the window opens on Cancel ([app.mygs.phone.Confirm.REMOVE_DEVICE]). */
@Composable
internal fun ConfirmDialog(title:String,action:String,close:()->Unit,confirm:()->Unit){
 val focus=remember{FocusRequester()}
 DialogFocus(focus)
 MygsDialog(close){
  BasicText(title,style=Phone.ScreenTitle.copy(textAlign=TextAlign.Center),maxLines=2,overflow=TextOverflow.Ellipsis)
  Buttons{
   DialogButton("Cancel",Answer.MAIN,Modifier.width(DIALOG_BUTTON).focusRequester(focus),Cue.BACK){close()}
   DialogButton(action,Answer.DANGER,Modifier.width(DIALOG_BUTTON)){confirm()}
  }
 }
}
