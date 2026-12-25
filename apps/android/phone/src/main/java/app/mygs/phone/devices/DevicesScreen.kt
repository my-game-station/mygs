package app.mygs.phone.devices

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.core.group.GroupView
import app.mygs.core.group.Member
import app.mygs.core.group.NearbyRow
import app.mygs.core.group.Screen
import app.mygs.core.group.endpointAddress
import app.mygs.core.group.GroupWords
import app.mygs.core.library.Filters
import app.mygs.core.library.HostStatus
import app.mygs.core.library.HostView
import app.mygs.core.library.hostLine
import app.mygs.core.library.libraryFilters
import app.mygs.core.library.trustState
import app.mygs.phone.DialogButton
import app.mygs.phone.DialogFocus
import app.mygs.phone.EntryFocus
import app.mygs.phone.LocalBottomRoom
import app.mygs.phone.LocalPhone
import app.mygs.phone.LocalUpright
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.Route
import app.mygs.phone.SheetSection
import app.mygs.phone.dialogKeys
import app.mygs.phone.phoneFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.BasicText
import app.mygs.ui.Cue
import app.mygs.ui.R
import app.mygs.ui.group.ChoicesDialog
import app.mygs.ui.group.choiceCircle
import app.mygs.ui.group.DigitsCard
import app.mygs.ui.group.GroupNameField
import app.mygs.ui.group.NearbyList
import app.mygs.ui.group.kindWord
import app.mygs.ui.group.nearbyItems
import app.mygs.ui.tr
import kotlinx.coroutines.delay
import app.mygs.phone.PhoneLook
import app.mygs.phone.solid
import app.mygs.phone.Answer
import app.mygs.phone.controllers.ControllersPart
import app.mygs.phone.tryFocus
import app.mygs.ui.DeviceArt
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.input.InputMode
import app.mygs.ui.group.countdown
import app.mygs.ui.ConnectionTestRows
import app.mygs.ui.PadKeysInDialog

/**
 * Devices: every controller of the group and the on-screen ones, then the devices, as on the PC. Alone, this
 * device and Nearby (alone devices with Pair, groups with Ask to join). Add device and More are in the top bar.
 * This phone's own ask opens a dialog over the page.
 */
@Composable
fun DevicesScreen(app:PhoneApp){
 val group=app.group
 // A join request shows as a toast and in the notifications: the page under it stays.
 val screen=when(val s=group.screen){is Screen.Approving->s.under;is Screen.Invited->s.under;else->s}
 val nav=app.nav
 var renaming by remember{mutableStateOf<Rename?>(null)}
 var removing by remember{mutableStateOf<Member?>(null)}
 var leaving by remember{mutableStateOf(false)}
 val controllers=remember{ControllersPart(app)}
 // Back: an ask is cancelled; an open sheet or edit closes.
 val hook=remember{{
  when{
   group.screen is Screen.Asking->{group.cancel();true}
   group.screen==Screen.Removed->{group.dismiss();true}
   renaming!=null->{renaming=null;true}
   removing!=null->{removing=null;true}
   leaving->{leaving=false;true}
   nav.addOpen->{nav.addOpen=false;true}
   nav.devicesMore->{nav.devicesMore=false;true}
   else->false
  }
 }}
 DisposableEffect(Unit){
  nav.devicesBack=hook
  onDispose{if(nav.devicesBack===hook)nav.devicesBack=null}
 }
 // While the list shows and the app is in front: the clock moves the 90 s Online rule; Nearby is looked for again.
 var now by remember{mutableStateOf(System.currentTimeMillis())}
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 LaunchedEffect(Unit){lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){
  app.pollRosters();group.nearby();controllers.refresh()
  var round=0
  while(true){delay(3000);controllers.refresh();if(++round%2!=0)continue;now=System.currentTimeMillis();app.pollRosters();if(round%10==0)group.nearby()}
 }}
 val view=(screen as? Screen.InGroup)?.view
 val nearby=when(screen){is Screen.Alone->screen.nearby;is Screen.InGroup->screen.nearby;else->emptyList()}
 val refused=when(screen){is Screen.Alone->screen.refused;is Screen.InGroup->screen.refused;else->null}
 val shelves=controllers.shelves(LocalUpright.current)
 val requesters=remember{HashMap<String,FocusRequester>()}
 fun focus(key:String)=requesters.getOrPut(key){FocusRequester()}
 // A controller starts on the first controller, else on this device.
 val firstKey=shelves.flatMap{it.second}.firstOrNull{it.key!="new"}?.key?:THIS_DEVICE
 EntryFocus{focus(firstKey).tryFocus()}
 // A sheet closing puts a controller's focus back on its card.
 val keyboard=LocalInputModeManager.current.inputMode==InputMode.Keyboard
 val lastSheet=remember{arrayOfNulls<String>(1)}
 LaunchedEffect(nav.controllerSheet,nav.newOpen){
  val was=lastSheet[0];val sheet=nav.controllerSheet?.let{"v$it"}?:if(nav.newOpen)"new" else null
  lastSheet[0]=sheet
  if(was!=null&&sheet==null&&keyboard)focus(was).tryFocus()
 }
 DevicesPage(app,view,nearby,group.status?.me?.name,now,shelves,::focus){group.ask(it)}
 controllers.Sheets()
 if(nav.devicesMore)MoreMenu(view?.name,{nav.devicesMore=false},{nav.devicesMore=false;renaming=Rename.Device(group.status?.me?.name.orEmpty())},
  {nav.devicesMore=false;renaming=Rename.Group(view?.name.orEmpty())}){nav.devicesMore=false;leaving=true}

 // A refusal is a dialog; Close hides it until the next refusal.
 var closedRefusal by remember(refused,group.asked){mutableStateOf(false)}
 if(refused!=null&&!closedRefusal)RefusedDialog(group.status?.outgoing.let{o->GroupWords.refusal(refused,o?.to,o?.waitSecs)}){closedRefusal=true}
 view?.members?.firstOrNull{it.id==nav.hostSheet&&!it.self}?.let{m->
  MemberMenu(app,m,app.model.views.firstOrNull{it.host.id==m.id},now){nav.hostSheet=null;removing=m}
 }
 if(nav.addOpen&&view!=null)AddDialog(nearby,{nav.addOpen=false}){nav.addOpen=false;group.ask(it)}
 when(screen){
  is Screen.Asking->AskingDialog(screen.digits,screen.to,screen.secondsLeft){group.cancel()}
  Screen.Removed->RemovedDialog{group.dismiss()}
  else->{}
 }
 renaming?.let{r->RenameDialog(r,{renaming=null}){name->when(r){is Rename.Device->group.renameDevice(name);is Rename.Group->group.renameGroup(name)}}}
 removing?.let{m->ConfirmDialog("Remove ${m.name} from the ${view?.name.orEmpty()} group?","Remove",{removing=null}){removing=null;group.remove(m.id)}}
 if(leaving)ConfirmDialog("Leave the ${view?.name.orEmpty()} group?","Leave",{leaving=false}){leaving=false;group.leave()}
}

/**
 * The page from plain values ([view] null: alone), so a debug build draws it without a group: every controller, then this
 * device and its group, each on a card; alone, "Not in a group" and Nearby.
 */
@Composable
internal fun DevicesPage(app:PhoneApp,view:GroupView?,nearby:List<NearbyRow>,me:String?,now:Long,controllers:List<Pair<String,List<ShelfCard>>>,focus:(String)->FocusRequester,
 ask:(String)->Unit){
 val upright=LocalUpright.current
 Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(start=if(upright)4.dp else 12.dp,end=if(upright)4.dp else 12.dp,top=8.dp,bottom=8.dp+LocalBottomRoom.current),verticalArrangement=Arrangement.spacedBy(6.dp)){
  controllers.forEach{(name,cards)->Shelf(name,cards,focus)}
  Shelf(if(view==null)"This device" else "${view.name} group · ${view.members.size} devices",deviceCards(app,view,me,now),focus)
  if(view==null){
   BasicText("Not in a group",Modifier.padding(start=4.dp),style=Phone.Row.copy(color=MygsColors.Muted))
   if(nearby.isNotEmpty()){
    SheetSection("Nearby")
    NearbyList(nearby,member=false){n->
     ItemRow(if(n.title.endsWith(" group"))R.drawable.ic_wifi else R.drawable.ic_monitor,"${n.title} · ${n.line}",null){Action(n.action,Modifier){ask(n.id)}}
    }
   }
  }
 }
}

/** This device first, then the others; a game that takes another player has its own card beside its host. */
private fun deviceCards(app:PhoneApp,view:GroupView?,me:String?,now:Long):List<ShelfCard> {
 val nav=app.nav
 fun art(kind:String,m:Member?):@Composable (Modifier)->Unit={DeviceArt(kind,m?.color?.let{c->Color(c)},it)}
 val self=view?.members?.firstOrNull{it.self}
 val own=ShelfCard(THIS_DEVICE,me?:"This phone","This device",state="Online",open={nav.devicesMore=true},art=art(self?.kind?:"phone",self))
 return listOf(own)+view?.members.orEmpty().filter{!it.self}.flatMap{m->
  val v=app.model.views.firstOrNull{it.host.id==m.id}
  val state=if(v!=null)trustState(v,app.model.lastContact[m.id]?:0,now) else if(m.online)"Online" else "Offline"
  listOfNotNull(
   ShelfCard("m${m.id}",m.name,if(state=="Online"&&v!=null)hostLine(v) else state,state=state,away=state=="Offline"||state=="Removed",menu=true,open={nav.hostSheet=m.id},art=art(m.kind,m)),
   app.rosters[m.id]?.takeIf{v!=null&&it.joinable}?.let{r->
    ShelfCard("j${m.id}","Join ${r.game?:"the game"}","On ${m.name}",open={app.join(m.id)}){Box(it,Alignment.Center){Image(painterResource(R.drawable.ic_gamepad_2),null,Modifier.size(36.dp),colorFilter=ColorFilter.tint(MygsColors.Accent))}}
   })
 }
}
internal const val THIS_DEVICE="me"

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
internal fun RequestDialog(title:String,line:String?,choices:List<Int>,request:String,close:()->Unit,pick:(Int?)->Unit,firstModifier:Modifier=Modifier,secondsLeft:Int=0,
 below:@Composable ()->Unit={if(secondsLeft>0)BasicText(countdown(secondsLeft),style=Phone.Caption.copy(textAlign=TextAlign.Center))}){
 val app=LocalPhone.current
 val first=remember(request){FocusRequester()}
 DialogFocus(first)
 MygsDialog(close){
  ChoicesDialog(title,line,choices,{if(it!=null)app.cue(Cue.CONFIRM);pick(it)},{label,click->
   DialogButton(label,Answer.PLAIN,Modifier.width(DIALOG_BUTTON),Cue.BACK,click)
  },Modifier.fillMaxWidth(),{i,_->if(i==0)Modifier.focusRequester(first).then(firstModifier) else Modifier},16.dp,Phone.ScreenTitle,
   choiceCircle(dialogInside(androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp.dp)),below)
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
  BasicText(label,style=Phone.Row.copy(color=ink,fontWeight=FontWeight.SemiBold),maxLines=1,overflow=TextOverflow.Ellipsis)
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


/** A typed field: the system keyboard by touch, Done submits. */
@Composable
fun Field(value:String,change:(String)->Unit,hint:String,modifier:Modifier,secret:Boolean=false,type:KeyboardType=KeyboardType.Text,autoFocus:Boolean=false,done:()->Unit){
 val focus=remember{FocusRequester()}
 if(autoFocus)LaunchedEffect(Unit){withFrameNanos{};runCatching{focus.requestFocus()}}
 Box(modifier.height(Phone.RowHeight).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).padding(horizontal=10.dp),contentAlignment=Alignment.CenterStart){
  BasicTextField(value,change,Modifier.fillMaxWidth().focusRequester(focus),singleLine=true,textStyle=Phone.Row,cursorBrush=SolidColor(MygsColors.Accent),
   visualTransformation=if(secret)PasswordVisualTransformation() else VisualTransformation.None,
   keyboardOptions=KeyboardOptions(keyboardType=if(secret)KeyboardType.Password else type,imeAction=ImeAction.Done),keyboardActions=KeyboardActions(onDone={done()}))
  if(value.isEmpty())BasicText(hint,style=Phone.Row.copy(color=MygsColors.Muted))
 }
}

@Composable
internal fun Title(text:String)=BasicText(text,Modifier.padding(start=8.dp,bottom=4.dp),style=Phone.ScreenTitle,maxLines=1,overflow=TextOverflow.Ellipsis)

@Composable
internal fun ErrorLine(text:String?){if(text!=null)BasicText(text,Modifier.padding(start=8.dp,top=4.dp),style=Phone.Caption.copy(color=MygsColors.Danger))}

/** A page button: every one on the page is 140 by 44, its label alone, centred; secondary unless given the accent. */
@Composable
private fun Action(label:String,modifier:Modifier,fill:Color=MygsColors.Raised,ink:Color=MygsColors.Foreground,onClick:()->Unit){
 Box(modifier.size(if(LocalUpright.current)104.dp else 140.dp,Phone.RowHeight).phoneFocus(onClick,look=if(fill==MygsColors.Accent)PhoneLook.GLOW else PhoneLook.FLAT).clip(RoundedCornerShape(Phone.ControlRadius)).background(fill).padding(horizontal=8.dp),contentAlignment=Alignment.Center){
  BasicText(label,style=Phone.Row.copy(color=ink,fontWeight=FontWeight.SemiBold),maxLines=1,overflow=TextOverflow.Ellipsis)
 }
}

/** A 60 dp card row: the icon, the name (over its [line], if any), and its one [button] at the right. */
@Composable
private fun ItemRow(icon:Int,name:String,line:String?,button:@Composable ()->Unit={}){
 Row(Modifier.padding(horizontal=8.dp).fillMaxWidth().heightIn(min=60.dp).background(MygsColors.Surface,RoundedCornerShape(Phone.CardRadius)).padding(start=12.dp,end=10.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
  Image(painterResource(icon),null,Modifier.size(20.dp),colorFilter=ColorFilter.tint(MygsColors.Foreground))
  Column(Modifier.weight(1f)){
   BasicText(name,style=Phone.ScreenTitle.copy(fontWeight=FontWeight.Bold),maxLines=if(LocalUpright.current)2 else 1,overflow=TextOverflow.Ellipsis)
   line?.let{BasicText(it,style=Phone.Caption,maxLines=1,overflow=TextOverflow.Ellipsis)}
  }
  button()
 }
}

/** A dialog's buttons, 12 apart, the secondary first; each is [DIALOG_BUTTON] wide, a lone one centred by the dialog. */
@Composable
private fun Buttons(content:@Composable RowScope.()->Unit)=Row(horizontalArrangement=Arrangement.spacedBy(12.dp),content=content)

/** Half a phone dialog's row: (480 - 2 x 24 - 12) / 2. */
internal val DIALOG_BUTTON=210.dp

/** A dialog card, one centred column; B (with the back cue) and Back close it: the dialog has its own window, so its keys are caught here ([dialogKeys]). */
/** The width inside [MygsDialog] on a screen [screen] wide: at most 480, less its padding. */
internal fun dialogInside(screen:androidx.compose.ui.unit.Dp)=minOf(screen,480.dp)-48.dp

@Composable
internal fun MygsDialog(close:()->Unit,menu:Boolean=false,content:@Composable ()->Unit){
 Dialog(onDismissRequest=close,properties=DialogProperties(usePlatformDefaultWidth=false)){
  PadKeysInDialog()
  // 480 wide (narrower on a narrow screen) and centred; its content scrolls when taller than the screen. A [menu]'s rows stand closer, so its last one is in sight.
  Column(Modifier.then(if(LocalUpright.current)Modifier.padding(horizontal=16.dp) else Modifier).widthIn(max=480.dp).fillMaxWidth().solid(MygsColors.Line).dialogKeys(close)
   .verticalScroll(rememberScrollState()).padding(horizontal=24.dp,vertical=if(menu)12.dp else 24.dp),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(if(menu)8.dp else 16.dp)){content()}
 }
}
