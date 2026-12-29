package app.mygs.phone.devices

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.core.group.GroupView
import app.mygs.core.group.Member
import app.mygs.core.group.NearbyRow
import app.mygs.core.group.Screen
import app.mygs.core.group.GroupWords
import app.mygs.core.library.hostLine
import app.mygs.core.library.trustState
import app.mygs.phone.Asking
import app.mygs.phone.EntryFocus
import app.mygs.phone.LocalBottomRoom
import app.mygs.phone.LocalUpright
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.SheetSection
import app.mygs.phone.phoneFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.BasicText
import app.mygs.ui.R
import app.mygs.ui.group.NearbyList
import kotlinx.coroutines.delay
import app.mygs.phone.controllers.ControllersPart
import app.mygs.phone.tryFocus
import app.mygs.ui.DeviceArt
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.input.InputMode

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
     ItemRow(if(n.title.endsWith(" group"))R.drawable.ic_wifi else R.drawable.ic_monitor,"${n.title} · ${n.line}"){Action(n.action,app.group.sending==n.id){ask(n.id)}}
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

/** A page button: every one on the page is 140 by 44, its label alone, centred. */
@Composable
private fun Action(label:String,asking:Boolean,onClick:()->Unit){
 Box(Modifier.size(if(LocalUpright.current)104.dp else 140.dp,Phone.RowHeight).phoneFocus(onClick).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).padding(horizontal=8.dp),contentAlignment=Alignment.Center){
  if(asking)Asking(MygsColors.Foreground) else BasicText(label,style=Phone.Button,maxLines=1,overflow=TextOverflow.Ellipsis)
 }
}

/** A 60 dp card row: the icon, the name and its one [button] at the right. */
@Composable
private fun ItemRow(icon:Int,name:String,button:@Composable ()->Unit){
 Row(Modifier.padding(horizontal=8.dp).fillMaxWidth().heightIn(min=60.dp).background(MygsColors.Surface,RoundedCornerShape(Phone.CardRadius)).padding(start=12.dp,end=10.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
  Image(painterResource(icon),null,Modifier.size(20.dp),colorFilter=ColorFilter.tint(MygsColors.Foreground))
  BasicText(name,Modifier.weight(1f),style=Phone.ScreenTitle.copy(fontWeight=FontWeight.Bold),maxLines=if(LocalUpright.current)2 else 1,overflow=TextOverflow.Ellipsis)
  button()
 }
}
