package app.mygs.receiver.tv

import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import app.mygs.core.group.Member
import app.mygs.core.group.Screen
import app.mygs.core.group.refusalLine
import app.mygs.core.library.*
import app.mygs.core.pads.*
import app.mygs.ui.*
import app.mygs.ui.group.*
import app.mygs.receiver.BuildConfig
import app.mygs.ui.R
import app.mygs.core.group.GroupController

/**
 * Devices (one trusted group): alone,
 * this device and Nearby (alone devices and groups); in a group, the group with Add device, Rename
 * group and Leave group, then its devices. A join request or the digits of this device's own ask
 * take the whole screen. Every item is a tile in one grid.
 */
@Composable
fun DevicesScreen(app:TvApp){
 val group=app.group
 val screen=group.screen
 var edit by remember{mutableStateOf<TvEdit?>(null)}
 var adding by remember{mutableStateOf(false)}
 var leaving by remember{mutableStateOf(false)}
 val join=rememberJoinRequest(group);val joining by androidx.compose.runtime.rememberUpdatedState(join)
 // A refusal shows once on its own card; Close hides that code until the page has none or this TV asks again.
 val refused=refusalOf(screen)
 var closedRefusal by remember{mutableStateOf<String?>(null)}
 // Cleared only when the page itself has none: a request over the page hides the refusal without ending it.
 LaunchedEffect(screen){if((screen is Screen.Alone||screen is Screen.InGroup)&&refused==null)closedRefusal=null}
 LaunchedEffect(group.asked){closedRefusal=null}
 // Leave and Add device belong to the group page: gone with it.
 LaunchedEffect(screen is Screen.InGroup){if(screen !is Screen.InGroup){leaving=false;adding=false}}
 // Back: an edit, a card or Add device closes; a request closes and stays for another member; an ask is cancelled.
 val hook=remember{{
  when{
   edit!=null->{edit=null;true}
   joining.back()->true
   group.screen is Screen.Approving||group.screen is Screen.Invited->{group.dismiss();true}
   group.screen is Screen.Asking->{group.cancel();true}
   group.screen==Screen.Removed->{group.dismiss();true}
   // In the order the cards are drawn.
   refusalOf(group.screen)?.let{it!=closedRefusal}==true->{closedRefusal=refusalOf(group.screen);true}
   leaving&&group.screen is Screen.InGroup->{leaving=false;true}
   adding&&group.screen is Screen.InGroup->{adding=false;true}
   else->false
  }
 }}
 DisposableEffect(Unit){
  app.nav.onBack=hook
  onDispose{if(app.nav.onBack===hook)app.nav.onBack=null}
 }
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 // Nearby: looked for every 30 s while the screen shows.
 LaunchedEffect(Unit){lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){while(true){group.nearby();delay(30_000)}}}
 var now by remember{mutableStateOf(System.currentTimeMillis())}
 LaunchedEffect(Unit){lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){while(true){now=System.currentTimeMillis();delay(3000)}}}
 val start=if(BuildConfig.LAUNCHER)TAB_START else 0.dp
 edit?.let{prompt->return EditPrompt(prompt,start){edit=null}}
 when(screen){
  is Screen.Asking->return AskingCard(pickLine(screen.digits,screen.to),screen.digits,screen.secondsLeft,start){group.cancel()}
  is Screen.Approving,is Screen.Invited->return JoinRequest(group,join,start)
  Screen.Removed->return NoticeCard("Removed from the group","OK",start){group.dismiss()}
  else->{}
 }
 val view=(screen as? Screen.InGroup)?.view
 val nearby=when(screen){is Screen.Alone->screen.nearby;is Screen.InGroup->screen.nearby;else->emptyList()}
 if(refused!=null&&refused!=closedRefusal)return NoticeCard(refusalLine(refused),"Close",start){closedRefusal=refused}
 if(leaving&&view!=null)return ConfirmCard("Leave the ${view.name} group?",null,"Leave",danger=true,start,{leaving=false}){leaving=false;group.leave()}
 if(adding&&view!=null)return AddDeviceCard(nearbyItems(nearby,member=true),start,{adding=false}){adding=false;group.ask(it)}
 // MyGS Launcher shows no pads here: no polling for them. A build constant, so the call stays stable.
 val (local,remote)=if(padsOnDevices())rememberPads(app) else emptyList<PadRef.Local>() to emptyMap()
 val me=group.status?.me
 val name=friendlyDeviceName(me?.name)
 val renameSelf={edit=TvEdit("Rename this device",me?.name.orEmpty(),"Save"){group.renameDevice(it)}}
 // Down from the tab bar lands on the first action, not the tile under the active tab.
 val firstAction=remember{FocusRequester()}
 val launcher=BuildConfig.LAUNCHER
 Column(Modifier.fillMaxSize().padding(top=TAB_TOP)){
  LazyVerticalGrid(GridCells.Fixed(4),Modifier.weight(1f)
   .then(if(launcher)Modifier.edgeFade(24.dp) else Modifier)
   .focusProperties{onEnter={if(requestedFocusDirection==androidx.compose.ui.focus.FocusDirection.Down)runCatching{firstAction.requestFocus()}}}.focusGroup(),
   contentPadding=tabGridPadding(),horizontalArrangement=Arrangement.spacedBy(18.dp),verticalArrangement=Arrangement.spacedBy(18.dp)){
   if(view==null){
    item(key="tv",span={GridItemSpan(maxLineSpan)}){SectionTitle("This device")}
    item(key="self"){Tile(Glyph.DEVICES,name,"Not in a group",Modifier.remembered("devices","self",first=true).focusRequester(firstAction),onClick=renameSelf)}
    if(padsOnDevices())items(local,key={"l${it.deviceId}"}){p->
     Tile(Glyph.PAD,p.name,"Test",Modifier.remembered("devices","l${p.deviceId}"),pad=remember(p.deviceId){localPadFamily(p.deviceId)}){app.nav.go(Route.PadTest(p))}
    }
    val items=nearbyItems(nearby,member=false)
    // Nearby always shows, with a rescan, so an alone device can always look for a group.
    item(key="nearby",span={GridItemSpan(maxLineSpan)}){SectionTitle("Nearby")}
    if(items.isEmpty())item(key="none",span={GridItemSpan(maxLineSpan)}){Txt("No devices nearby",Tv.Caption)}
    items(items,key={"n${it.id}"}){n->
     Tile(Glyph.PLUS,n.title,"${n.line} · ${n.action}",Modifier.remembered("devices","n${n.id}")){group.ask(n.id)}
    }
    item(key="find"){Tile(Glyph.RETRY,"Find devices","",Modifier.remembered("devices","find")){group.nearby()}}
    return@LazyVerticalGrid
   }
   item(key="group",span={GridItemSpan(maxLineSpan)}){SectionTitle("${view.name} group · ${view.members.size} devices")}
   item(key="add"){Tile(Glyph.PLUS,"Add device","",Modifier.remembered("devices","add",first=true).focusRequester(firstAction)){adding=true;group.nearby()}}
   item(key="rename"){Tile(Glyph.SETTINGS,"Rename group","",Modifier.remembered("devices","rename"),icon=R.drawable.ic_pencil){
    edit=TvEdit("Rename group",view.name,"Save"){group.renameGroup(it)}
   }}
   item(key="leave"){Tile(Glyph.DEVICES,"Leave group","",Modifier.remembered("devices","leave"),icon=R.drawable.ic_log_out,danger=true){leaving=true}}
   view.members.forEach{m->
    val host=app.model.views.firstOrNull{it.host.id==m.id}
    item(key="m${m.id}"){
     if(m.self)Tile(Glyph.DEVICES,"$name (this device)",if(padsOnDevices())controllersLine(local.size) else "",Modifier.remembered("devices","self"),color=m.color,onClick=renameSelf)
     else if(host!=null)Tile(Glyph.DEVICES,m.name,hostLine(host),Modifier.remembered("devices",m.id),status=trustState(host,app.model.lastContact[m.id]?:0,now),color=m.color){app.nav.go(Route.Device(m.id))}
     else Tile(Glyph.DEVICES,m.name,kindWord(m.kind),Modifier.remembered("devices",m.id),status=memberState(m),color=m.color){app.nav.go(Route.Device(m.id))}
    }
    if(m.self&&padsOnDevices())items(local,key={"l${it.deviceId}"}){p->
     Tile(Glyph.PAD,p.name,"Test",Modifier.remembered("devices","l${p.deviceId}"),pad=remember(p.deviceId){localPadFamily(p.deviceId)}){app.nav.go(Route.PadTest(p))}
    }
    if(host!=null&&padsOnDevices())items(remote[m.id].orEmpty(),key={"r${m.id}${it.id}"}){p->
     Tile(Glyph.PAD,p.name,p.line,Modifier.remembered("devices","r${m.id}${p.id}"),pad=p.family){app.nav.go(Route.PadTest(PadRef.Remote(m.id,p.id,p.name,m.name,p.family)))}
    }
   }
  }
 }
}

/** A member's status word when the library does not follow it (a phone or a TV). */
internal fun memberState(m:Member)=if(m.online)"Online" else "Offline"

/** What a pair request needs besides the group's own state: the new group's name ([field], null when it has one) and the keyboard while it is typed. */
internal class JoinRequestState(field:String?){
 var name by mutableStateOf(field)
 var named by mutableStateOf(field==null)
 var typing by mutableStateOf<TvEdit?>(null)
 /** Back closes the keyboard first; false when it is not open. */
 fun back()=(typing!=null).also{typing=null}
}
@Composable
internal fun rememberJoinRequest(group:GroupController):JoinRequestState{
 val asked=group.screen as? Screen.Approving
 return remember(asked?.request){JoinRequestState(asked?.groupNameField)}
}

/** The group's request to answer now, on the Devices page and over any other: two alone devices name the group first, then the three numbers. */
@Composable
internal fun JoinRequest(group:GroupController,state:JoinRequestState,start:androidx.compose.ui.unit.Dp){
 state.typing?.let{return EditPrompt(it,start){state.typing=null}}
 when(val s=group.screen){
  is Screen.Approving->{
   val title=approverTitle(s.name,group.status?.group?.name)
   val name=state.name
   if(name!=null&&!state.named)NameGroupCard(title,name,s.request,start,{state.typing=TvEdit("Group name",name,"Save"){state.name=it}}){state.named=true}
   else RequestDialog(title,null,s.choices,s.request,start,s.secondsLeft,{group.pick(it,name)})
  }
  is Screen.Invited->RequestDialog(invitedTitle(s),invitedLine(s),s.choices,s.request,start,s.secondsLeft,{group.pick(it)})
  else->{}
 }
}

/** The request card: three circles and Reject; focus starts on the first circle, Back closes it and leaves the request. */
@Composable
internal fun RequestDialog(title:String,line:String?,choices:List<Int>,request:String,start:androidx.compose.ui.unit.Dp,secondsLeft:Int,onPick:(Int?)->Unit){
 val first=remember(request){FocusRequester()}
 val ui=LocalTvUi.current
 // A controller's A picks through the circle's own guarded pick, so it fills and the others dim as with the centre key.
 val picks=remember(request){List(choices.size){arrayOfNulls<()->Unit>(1)}}
 val keys=picks.map{ref->circleKeys{ref[0]?.invoke()}}
 PairCard(start){
  ChoicesDialog(title,line,choices,{v->if(v!=null)ui.cue(Cue.CONFIRM);onPick(v)},{label,click->PairButtons(PairAction(label,ButtonKind.SECONDARY,click),focus=null)},
   Modifier.fillMaxWidth(),{i,pick->picks[i][0]=pick;if(i==0)keys[0].focusRequester(first) else keys[i]},titleStyle=Tv.PageTitle){
   // The time left under the circles, as on the requester's card.
   if(secondsLeft>0)PairLine(countdown(secondsLeft))
  }
 }
 LaunchedEffect(request){runCatching{first.requestFocus()}}
}

/** Add device: the alone devices nearby as full-width rows, 8 apart, then Close. */
@Composable
internal fun AddDeviceCard(items:List<NearbyItem>,start:androidx.compose.ui.unit.Dp,close:()->Unit,ask:(String)->Unit)=PairCard(start){
 PairTitle("Add device")
 PairLine(if(items.isEmpty())"No devices nearby" else "Looking nearby")
 val first=remember{FocusRequester()}
 val closing=remember{FocusRequester()}
 var focused by remember{mutableStateOf<String?>(null)}
 // shortcut: no scroll, so about four rows fit the card on a 540 dp screen; scroll the rows if more are ever found.
 if(items.isNotEmpty())Column(Modifier.fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(8.dp)){
  items.forEachIndexed{i,n->WindowButton(n.title,{ask(n.id)},Modifier.fillMaxWidth().height(44.dp).onFocusChanged{if(it.isFocused)focused=n.id}
   .then(if(i==0)Modifier.focusRequester(first) else Modifier))}
 }
 WindowButton("Close",close,Modifier.width(PAIR_BUTTON).height(44.dp).focusRequester(closing))
 LaunchedEffect(Unit){runCatching{if(items.isEmpty())closing.requestFocus() else first.requestFocus()}}
 // The focused device left the list (it joined a group or went away): focus moves to the first row, else Close.
 LaunchedEffect(items.map{it.id}){val f=focused;if(f!=null&&items.none{it.id==f}){focused=null;runCatching{if(items.isEmpty())closing.requestFocus() else first.requestFocus()}}}
}

/** The refusal a page shows, if any. */
internal fun refusalOf(screen:Screen)=when(screen){is Screen.Alone->screen.refused;is Screen.InGroup->screen.refused;else->null}

/** A name typed on the on-screen keyboard. */
internal class TvEdit(val title:String,val initial:String,val action:String,val submit:(String)->Unit)

@Composable
private fun EditPrompt(prompt:TvEdit,start:androidx.compose.ui.unit.Dp,close:()->Unit){
 var value by remember(prompt){mutableStateOf(prompt.initial)}
 Column(Modifier.fillMaxSize().padding(top=18.dp,start=start),verticalArrangement=Arrangement.spacedBy(12.dp)){
  Txt(prompt.title,Tv.PageTitle)
  Keyboard(value,TEXT_KEYS,prompt.action,{value=it.take(40)},{
   val name=value.trim()
   if(name.isNotEmpty()){prompt.submit(name);close()}
  })
 }
}

/** This device's controllers on its own card. */
internal fun controllersLine(count:Int)=when(count){0->"No controllers";1->"1 controller";else->"$count controllers"}

/** What a member's page offers, in order: never Rename (a device renames only itself, on its own card). */
internal fun memberActions(host:Boolean,online:Boolean,canWake:Boolean)=buildList{
 if(!online&&canWake)add("Wake")
 if(host){add("Browse games");add("Check now")}
 add("Details")
 add("Remove from group")
}

/** Where a tab's content starts inside the screen's safe margin: MyGS Launcher's shared content start, MyGS TV's own 8 dp. */
internal val TAB_START get()=if(BuildConfig.LAUNCHER)Tv.ContentStart-Tv.SafeX else 8.dp
internal val TAB_TOP get()=if(BuildConfig.LAUNCHER)6.dp else 18.dp
/**
 * A tile grid's padding: tiles start on [TAB_START], and in MyGS Launcher a lifted tile and its shadow have room at the
 * top and bottom (the grid clips vertically).
 */
internal fun tabGridPadding()=if(BuildConfig.LAUNCHER)PaddingValues(start=TAB_START,end=TAB_START,top=24.dp,bottom=40.dp) else PaddingValues(8.dp)

/** The name to show for this device: a raw model id ("sdk_google_atv64_amati_x86_64") reads as "This TV". */
internal fun friendlyDeviceName(name:String?,launcher:Boolean=BuildConfig.LAUNCHER)=
 if(!launcher)name?:"This TV" else name?.trim()?.takeUnless{it.isEmpty()||RAW_ID.matches(it)}?:"This TV"
private val RAW_ID=Regex("[a-z0-9]+(_[a-z0-9]+)+")

/** MyGS Launcher has a Controllers tab: Devices then shows devices only. */
fun padsOnDevices(launcher:Boolean=BuildConfig.LAUNCHER)=!launcher

/** A device's icon in its group's colour for it, the same on every device; [plain] when it is the only one of its kind. */
private fun deviceInk(color:Int?,plain:androidx.compose.ui.graphics.Color)=color?.let{androidx.compose.ui.graphics.Color(it)}?:plain

/** One device or controller: icon, name and one status line. */
@Composable
internal fun Tile(glyph:Glyph,title:String,line:String,modifier:Modifier,status:String?=null,pad:String?=null,
 /** A Lucide drawable in place of [glyph]. */
 @androidx.annotation.DrawableRes icon:Int?=null,danger:Boolean=false,
 /** The device's colour in its group ([Member.color]); null draws it as every other tile. */
 color:Int?=null,onClick:(()->Unit)?){
 // MyGS TV keeps its own tiles: the accent glyph, no danger ink.
 val launcher=BuildConfig.LAUNCHER
 val ink=if(danger&&launcher)Tv.Danger else deviceInk(color,Tv.Accent)
 Column(modifier.tvFocus(onClick,grow=0.04f,kind=FocusLook.TILE).clip(RoundedCornerShape(Tv.CardRadius)).background(Tv.Surface).padding(18.dp).height(112.dp)){
  when{
   pad!=null->PadIcon(pad,Modifier.height(40.dp).aspectRatio(PAD_ART_RATIO))
   icon!=null&&launcher->androidx.compose.foundation.Image(androidx.compose.ui.res.painterResource(icon),null,Modifier.size(28.dp),colorFilter=androidx.compose.ui.graphics.ColorFilter.tint(ink))
   else->GlyphIcon(glyph,28.dp,ink)
  }
  Spacer(Modifier.weight(1f))
  Txt(title,if(danger&&launcher)Tv.ItemTitle.copy(color=Tv.Danger) else Tv.ItemTitle)
  Spacer(Modifier.height(4.dp))
  Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
   status?.let{StatusDot(it)}
   if(line.isNotEmpty())Txt(line,Tv.Caption)
  }
 }
}

/** A member's page: Wake, Browse games and Check now for a host, its details, and Remove from group. */
@Composable
fun DeviceScreen(app:TvApp,hostId:String){
 val status=app.group.status
 val member=status?.group?.members?.firstOrNull{it.id==hostId}
 if(member==null||status.group==null)return Empty("This device is no longer in the group","Devices"){app.nav.back()}
 val groupName=status.group!!.name
 val v=app.model.views.firstOrNull{it.host.id==hostId}
 var confirm by remember{mutableStateOf(false)}
 // Back closes the question first.
 val hook=remember{{if(confirm){confirm=false;true}else false}}
 DisposableEffect(Unit){
  app.nav.onBack=hook
  onDispose{if(app.nav.onBack===hook)app.nav.onBack=null}
 }
 if(confirm)return ConfirmCard("Remove ${member.name} from the $groupName group?",null,"Remove",danger=true,
  if(BuildConfig.LAUNCHER)TAB_START else 0.dp,{confirm=false}){confirm=false;app.group.remove(hostId);app.nav.back()}
 val online=v?.status==HostStatus.ONLINE||(v==null&&member.online)
 val actions=memberActions(v!=null,online,app.model.canWake(hostId))
 Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(top=28.dp,start=if(BuildConfig.LAUNCHER)TAB_START else 0.dp)){
  Row(verticalAlignment=Alignment.CenterVertically){GlyphIcon(Glyph.DEVICES,32.dp,deviceInk(member.color,Tv.Foreground));Spacer(Modifier.width(14.dp));Txt(member.name,Tv.PageTitle)}
  Spacer(Modifier.height(10.dp))
  Row(horizontalArrangement=Arrangement.spacedBy(16.dp),verticalAlignment=Alignment.CenterVertically){
   StatusDot(if(v!=null)trustState(v,app.model.lastContact[hostId]?:0,System.currentTimeMillis()) else memberState(member))
   Txt(if(v!=null)hostLine(v) else kindWord(member.kind),Tv.Caption)
  }
  Spacer(Modifier.height(24.dp))
  Column(Modifier.width(520.dp),verticalArrangement=Arrangement.spacedBy(10.dp)){
   actions.forEachIndexed{i,action->
    val focus=Modifier.remembered("device:$hostId",action,first=i==0)
    when(action){
     "Wake"->InfoRow("Wake",app.model.wakeStatus[hostId].orEmpty(),focus){app.model.wakeHost(hostId)}
     "Browse games"->InfoRow("Browse games","${v?.games?.count{it.ready&&!it.demoOrTest}?:0} ready",focus){libraryFilters=Filters(host=hostId);app.nav.home(Tab.LIBRARY)}
     "Check now"->InfoRow("Check now",if(v?.status==HostStatus.CHECKING)"Checking" else "",focus){app.group.refresh();app.model.refresh()}
     "Details"->{
      InfoRow("Kind",kindWord(member.kind),focus)
      v?.let{h->
       if(h.status==HostStatus.ONLINE)ConnectionTestRows(h.host,app.ui.settings)
       if(h.host.address.isNotEmpty())InfoRow("Address",h.host.address)
       h.host.quiet?.let{InfoRow("Quiet mode while streaming",if(it)"On" else "Off")}
      }
     }
     "Remove from group"->InfoRow("Remove from group","",focus){confirm=true}
    }
   }
  }
 }
}
