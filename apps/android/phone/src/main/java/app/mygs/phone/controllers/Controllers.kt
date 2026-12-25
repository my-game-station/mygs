package app.mygs.phone.controllers

import app.mygs.phone.Confirm
import app.mygs.phone.DialogFocus
import app.mygs.phone.EntryFocus
import app.mygs.phone.sheetScroll
import android.os.Build
import android.view.InputDevice
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.Template
import app.mygs.core.virtual.VirtualController
import app.mygs.core.virtual.defaults
import app.mygs.core.virtual.gamesByController
import app.mygs.core.virtual.newController
import app.mygs.phone.DialogButton
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.RightSheet
import app.mygs.phone.Route
import app.mygs.phone.SheetRow
import app.mygs.phone.SheetTitle
import app.mygs.phone.devices.MygsDialog
import app.mygs.phone.devices.Field
import app.mygs.ui.MygsColors
import app.mygs.ui.Cue
import app.mygs.ui.KeyboardMouseArt
import app.mygs.ui.PadArt
import app.mygs.ui.R
import app.mygs.ui.localPadFamily
import app.mygs.ui.localPads
import app.mygs.phone.Answer
import app.mygs.phone.PhoneNav
import app.mygs.phone.devices.ShelfCard
import app.mygs.core.library.HostStatus
import app.mygs.core.pads.HostPad
import app.mygs.core.pads.parseHostPads
import kotlin.math.roundToInt

/** A battery at or under this share is shown in the warning colour, as on the PC. */
private const val LOW=0.2f

/** The phone's own controllers, read off the input devices. */
private fun localCards(nav:PhoneNav):List<ShelfCard> = localPads().map{p->
 val battery=if(Build.VERSION.SDK_INT>=31)InputDevice.getDevice(p.deviceId)?.batteryState?.takeIf{it.isPresent} else null
 val level=battery?.capacity?.takeIf{!it.isNaN()}
 val family=localPadFamily(p.deviceId)
 ShelfCard("p${p.deviceId}",p.name,"This device",level?.let{"${(it*100).roundToInt()}%"},level!=null&&level<=LOW,battery?.status==android.hardware.BatteryState.STATUS_CHARGING,
  open={nav.go(Route.PadTest(p.deviceId,p.name))}){PadArt(family,it,labels=false)}
}

/** The controllers of the other devices: read only here. */
private fun hostCards(app:PhoneApp,pads:Map<String,List<HostPad>>):List<ShelfCard> = pads.flatMap{(host,list)->
 val name=app.model.host(host)?.name.orEmpty()
 list.map{p->ShelfCard("r$host:${p.id}",p.name,name,p.battery?.let{"$it%"},(p.battery?:100)<=LOW*100,p.charging){PadArt(p.family,it,labels=false)}}
}

/** What the Devices page shows and does about controllers: every one attached to a device of the group, then the on-screen ones, ready-made first, and New. */
class ControllersPart(private val app:PhoneApp){
 private val nav=app.nav
 private var local by mutableStateOf(localCards(nav))
 private var remote by mutableStateOf(mapOf<String,List<HostPad>>())
 private var version by mutableStateOf(0)
 private val ready=defaults().map{it.id}.toSet()
 private var renaming by mutableStateOf<VirtualController?>(null)
 private var deleting by mutableStateOf<VirtualController?>(null)
 private var creating by mutableStateOf<Template?>(null)

 /** Reads the attached controllers again, here and on every online host. */
 fun refresh(){
  local=localCards(nav)
  val online=app.model.views.filter{it.status==HostStatus.ONLINE}.map{it.host.id}
  remote=remote.filterKeys{it in online}
  online.forEach{id->app.model.submit{
   val list=app.model.feature(id,"GET","/mygs/v1/controllers")?.takeIf{it.status==200}?.let{runCatching{parseHostPads(String(it.body))}.getOrNull()}.orEmpty()
   app.post{remote=if(list.isEmpty())remote-id else remote+(id to list)}
  }}
 }
 private fun changed(){version++}

 /** The rows by name: sideways one, upright the on-screen ones have their own. */
 @Composable
 fun shelves(upright:Boolean):List<Pair<String,List<ShelfCard>>>{
  val virtuals=remember(version){app.virtuals.all()}
  val games=remember(version,app.model.titles){gamesByController(app.virtuals,app.model.titles)}
  val attached=local+remember(remote){hostCards(app,remote)}
  val screen=if(upright)"" else "On screen · "
  val own=virtuals.map{vc->
   ShelfCard("v${vc.id}",vc.name,"$screen${virtualLine(vc,vc.id in ready,games[vc.id].orEmpty())}",menu=true,open={nav.controllerSheet=vc.id}){m->
    if(vc.kind==Kind.KEYBOARD_MOUSE)KeyboardMouseArt(m) else PadArt(if(vc.kind==Kind.PS5)"dualsense" else "xbox_series",m,labels=false)
   }
  }+ShelfCard("new","New",if(upright)"" else "On screen",open={nav.newOpen=true}){
   Box(it,Alignment.Center){Image(painterResource(R.drawable.ic_plus),null,Modifier.size(28.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))}
  }
  return if(!upright)listOf("Controllers" to attached+own) else listOf("Controllers" to attached,"On-screen controllers" to own).filter{it.second.isNotEmpty()}
 }

 private fun edit(vc:VirtualController){
  // A ready-made one is never changed: Edit makes a copy first.
  val target=if(vc.id in ready)app.virtuals.duplicate(vc.id) else vc
  nav.controllerSheet=null
  if(target!=null){changed();nav.go(Route.Editor(target.id))}
 }

 /** The sheets and dialogs of the on-screen controllers, over the page. */
 @Composable
 fun Sheets(){
  val virtuals=remember(version){app.virtuals.all()}
  virtuals.firstOrNull{it.id==nav.controllerSheet}?.let{vc->
   ActionsSheet(app,vc,vc.id in ready,edit={edit(vc)},
    duplicate={nav.controllerSheet=null;if(app.virtuals.duplicate(vc.id)!=null)changed()},
    rename={renaming=vc},delete={deleting=vc})
  }
  if(nav.newOpen)NewSheet(app){t->creating=t}
  renaming?.let{vc->
   NameDialog(app,"Rename",vc.name,"Save",{renaming=null}){name->
    app.virtuals.save(vc.copy(name=name)).also{if(it){changed();nav.controllerSheet=null}}
   }
  }
  creating?.let{t->
   NameDialog(app,"New ${t.label}",t.label,"Create",{creating=null}){name->
    val vc=newController(t,name)
    app.virtuals.save(vc).also{if(it){nav.newOpen=false;changed();nav.go(Route.Editor(vc.id))}}
   }
  }
  deleting?.let{vc->DeleteDialog(app,vc,{deleting=null}){app.virtuals.delete(vc.id).also{if(it){nav.controllerSheet=null;changed()}}}}
 }
}

/** A virtual controller's actions: Edit (a copy, for a ready-made one), Duplicate, and on the owner's own Rename and Delete. */
@Composable
private fun ActionsSheet(app:PhoneApp,vc:VirtualController,ready:Boolean,edit:()->Unit,duplicate:()->Unit,rename:()->Unit,delete:()->Unit){
 val first=remember{FocusRequester()}
 EntryFocus(first,sheet=true)
 RightSheet({app.nav.controllerSheet=null},280.dp,vc.name,name=true){
  Column(Modifier.fillMaxSize().sheetScroll(rememberScrollState()).padding(12.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
   SheetTitle(vc.name,Modifier.padding(start=8.dp))
   BasicText(vc.kind.label,Modifier.padding(start=8.dp,bottom=4.dp),style=Phone.Caption)
   SheetRow(if(ready)"Edit a copy" else "Edit",edit,Modifier.focusRequester(first))
   SheetRow("Duplicate",duplicate)
   if(!ready){
    SheetRow("Rename",rename)
    SheetRow("Delete",delete,ink=MygsColors.Danger)
   }
  }
 }
}

/** New: the kind it starts from; a name is asked next. */
@Composable
private fun NewSheet(app:PhoneApp,pick:(Template)->Unit){
 val first=remember{FocusRequester()}
 EntryFocus(first,sheet=true)
 RightSheet({app.nav.newOpen=false},280.dp,"New controller"){
  Column(Modifier.fillMaxSize().sheetScroll(rememberScrollState()).padding(12.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
   SheetTitle("New controller",Modifier.padding(start=8.dp,bottom=4.dp))
   Template.entries.forEachIndexed{i,t->SheetRow(t.label,{pick(t)},if(i==0)Modifier.focusRequester(first) else Modifier)}
  }
 }
}

/** A name for a virtual controller ([controllerName]); [save] returns false when it could not be saved. */
@Composable
private fun NameDialog(app:PhoneApp,title:String,initial:String,confirm:String,close:()->Unit,save:(String)->Boolean){
 var text by remember{mutableStateOf(initial)}
 var failed by remember{mutableStateOf(false)}
 val name=controllerName(text)
 val submit={name?.let{if(save(it))close() else failed=true}}
 MygsDialog(close){
  BasicText(title,style=Phone.ScreenTitle)
  Field(text,{text=it.take(NAME_MAX);failed=false},"Name",Modifier.width(280.dp),autoFocus=true,done={submit()})
  if(failed)BasicText("Could not save",style=Phone.Caption.copy(color=MygsColors.Danger))
  Row(horizontalArrangement=Arrangement.spacedBy(8.dp)){
   DialogButton(confirm,if(name!=null)Answer.MAIN else Answer.OFF,Modifier){submit()}
   DialogButton("Cancel",Answer.PLAIN,Modifier,Cue.BACK){close()}
  }
 }
}

/** Delete asks first; Cancel has the first focus so a stray press keeps the controller ([Confirm.DELETE_CONTROLLER]). [delete] returns false when nothing could be deleted. */
@Composable
private fun DeleteDialog(app:PhoneApp,vc:VirtualController,close:()->Unit,delete:()->Boolean){
 val cancel=remember{FocusRequester()};val action=remember{FocusRequester()}
 var failed by remember{mutableStateOf(false)}
 DialogFocus(if(Confirm.DELETE_CONTROLLER.onAction)action else cancel)
 MygsDialog(close){
  BasicText("Delete ${vc.name}?",style=Phone.ScreenTitle,maxLines=1,overflow=TextOverflow.Ellipsis)
  if(failed)BasicText("Could not delete",style=Phone.Caption.copy(color=MygsColors.Danger))
  Row(horizontalArrangement=Arrangement.spacedBy(8.dp)){
   DialogButton("Cancel",Answer.MAIN,Modifier.focusRequester(cancel),Cue.BACK){close()}
   DialogButton("Delete",Answer.DANGER,Modifier.focusRequester(action)){if(delete())close() else failed=true}
  }
 }
}
