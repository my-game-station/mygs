package app.mygs.phone.devices

import android.view.InputDevice
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import app.mygs.ui.BasicText
import androidx.compose.foundation.verticalScroll
import android.os.SystemClock
import app.mygs.phone.Closes
import app.mygs.phone.Confirm
import app.mygs.phone.joinBack
import app.mygs.phone.EntryFocus
import app.mygs.phone.sheetScroll
import app.mygs.phone.tryFocus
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
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import app.mygs.core.join.JoinState
import app.mygs.core.virtual.ControllerChoice.Active
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.RightSheet
import app.mygs.phone.SheetRow
import app.mygs.phone.SheetSection
import app.mygs.phone.play.MenuButton
import app.mygs.phone.play.OnScreenController
import app.mygs.receiver.controllerTypeOf
import app.mygs.ui.MygsColors
import app.mygs.ui.Cue
import app.mygs.ui.R
import app.mygs.ui.localPads
import app.mygs.phone.LocalUpright
import app.mygs.phone.PageTop
import app.mygs.ui.TitleArt

/** One controller a join can play: a physical pad on this phone ([device]) or a virtual controller. */
class JoinPick(val label:String,val active:Active)

/** Physical pads first, then the virtual controllers without keys and mouse (the ready-made ones included). */
fun joinPicks(app:PhoneApp):List<JoinPick> =
 localPads().mapNotNull{p->InputDevice.getDevice(p.deviceId)?.let{d->JoinPick(p.name,Active.Physical(d.id,controllerTypeOf(d.vendorId,d.productId)))}}+
  joinableControllers(app.virtuals.all()).map{JoinPick(it.name,Active.Virtual(it))}

/** The virtual controller Auto falls back to for [pick]: itself, else the last one picked, else the first that can join. */
fun fallback(app:PhoneApp,pick:Active)=(pick as? Active.Virtual)?.vc?:app.joiner.lastVirtual?:joinableControllers(app.virtuals.all()).firstOrNull()

private fun same(a:Active?,b:Active)=when{
 a is Active.Physical&&b is Active.Physical->a.deviceId==b.deviceId
 a is Active.Virtual&&b is Active.Virtual->a.vc.id==b.vc.id
 else->false
}

/** Devices' Join: the game running on [hostId] and the one controller that joins it; a tap or A joins. */
@Composable
fun JoinScreen(app:PhoneApp,hostId:String){
 val roster=app.rosters[hostId]
 val picks=remember(app.joiner.padsVersion){joinPicks(app)}
 LaunchedEffect(hostId){app.pollRoster(hostId)}
 val first=remember{FocusRequester()}
 EntryFocus(first,late=picks.isNotEmpty())
 Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(12.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
  // The running game's logo when the host's library has it by that name, else its name.
  val shown=roster?.game?.let{n->app.model.views.firstOrNull{it.host.id==hostId}?.games?.firstOrNull{it.name==n}}
  val upright=LocalUpright.current
  if(upright)PageTop("Join",onBack={app.back()},modifier=Modifier.padding(bottom=8.dp))
  if(upright&&shown==null)roster?.game?.let{BasicText(it,Modifier.padding(start=8.dp),style=Phone.ItemTitle)}
  else if(shown==null)BasicText(roster?.game?.let{"Join $it"}?:"Join",Modifier.padding(start=8.dp),style=Phone.ScreenTitle)
  else{
   if(!upright)BasicText("Join",Modifier.padding(start=8.dp),style=Phone.ScreenTitle)
   TitleArt(app.art,shown,app.post,Modifier.padding(start=8.dp,top=4.dp).widthIn(max=320.dp).fillMaxWidth().height(56.dp),Alignment.CenterStart){
    BasicText(it,style=Phone.ItemTitle,maxLines=2)
   }
  }
  BasicText(app.model.host(hostId)?.name.orEmpty(),Modifier.padding(start=8.dp),style=Phone.Caption)
  app.joiner.message?.let{BasicText(it,Modifier.padding(start=8.dp,top=4.dp),style=Phone.Caption.copy(color=MygsColors.Danger))}
  if(roster?.joinable!=true)BasicText("No game is running",Modifier.padding(start=8.dp,top=8.dp),style=Phone.Row.copy(color=MygsColors.Muted))
  else if(picks.isEmpty())BasicText("No controller can join",Modifier.padding(start=8.dp,top=8.dp),style=Phone.Row.copy(color=MygsColors.Muted))
  else{
   SheetSection("Controller")
   picks.forEachIndexed{i,p->SheetRow(p.label,{app.joinWith(hostId,p)},if(i==0)Modifier.focusRequester(first) else Modifier)}
  }
 }
}

/**
 * Joined: a virtual controller's layout full screen, or "Playing with" the physical pad. ☰ (and Back, or B while a
 * virtual one plays) opens the sheet with Leave and the controllers to swap to; Leave asks first. Guide held 2 s also leaves.
 */
@Composable
fun JoinedScreen(app:PhoneApp){
 val j=app.joiner
 val s=j.session?:return
 var menu by remember{mutableStateOf(false)}
 var sure by remember{mutableStateOf(false)}
 // B and Back close the leave question first, then the sheet.
 fun toggle(){
  when(joinBack(sure,menu)){
   Closes.QUESTION->{app.cue(Cue.BACK);sure=false}
   Closes.SHEET->{app.cue(Cue.BACK);menu=false}
   else->{app.cue(Cue.CONFIRM);menu=true}
  }
 }
 BackHandler{toggle()}
 val game=j.roster?.game?:"the game"
 Box(Modifier.fillMaxSize().background(Color.Black).windowInsetsPadding(WindowInsets.displayCutout)
  .onPreviewKeyEvent{
   when(it.key){
    Key.DirectionUp,Key.DirectionDown,Key.DirectionLeft,Key.DirectionRight->{if(it.type==KeyEventType.KeyDown)app.lastMoveAt=SystemClock.uptimeMillis();false}
    Key.ButtonB->{if(it.type==KeyEventType.KeyUp)toggle();true}
    else->false
   }
  }){
  if(j.showing)OnScreenController(j)
  else Column(Modifier.align(Alignment.Center),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(4.dp)){
   BasicText(if(s.state is JoinState.Connecting)"Joining $game" else "Playing with ${j.padName?:"a controller"}",style=Phone.ScreenTitle)
   BasicText("$game on ${j.host?.name.orEmpty()}",style=Phone.Caption)
   BasicText("Hold Guide to leave",style=Phone.Hint)
  }
  (s.state as? JoinState.Joined)?.note?.let{BasicText(it,Modifier.align(Alignment.TopCenter).padding(top=8.dp),style=Phone.Caption.copy(color=MygsColors.Warn))}
  MenuButton({toggle()},Modifier.align(Alignment.TopStart))
  DisposableEffect(menu){j.menu=menu;onDispose{j.menu=false}}
  if(menu)JoinMenu(app,sure,{sure=it}){sure=false;menu=false}
 }
}

/**
 * The join sheet: Leave, then the controllers to swap to. It opens on the current controller, so a stray A does not
 * leave; A on Leave asks "Leave the game?" in place with focus on Leave: A leaves, B stays ([Confirm.LEAVE_JOIN]).
 */
@Composable
private fun JoinMenu(app:PhoneApp,sure:Boolean,ask:(Boolean)->Unit,close:()->Unit){
 val j=app.joiner
 val picks=remember(j.padsVersion){joinPicks(app)}
 val first=remember{FocusRequester()};val leave=remember{FocusRequester()};val stay=remember{FocusRequester()}
 val at=picks.indexOfFirst{same(j.session?.pick,it.active)}
 EntryFocus(if(at<0)leave else first,sheet=true,always=true)
 // Asked: focus on the action. Answered (B drops the Stay row it may sit on): back on Leave.
 val asked=remember{booleanArrayOf(false)}
 LaunchedEffect(sure){if(sure||asked[0])(if(sure&&!Confirm.LEAVE_JOIN.onAction)stay else leave).tryFocus();asked[0]=asked[0]||sure}
 RightSheet({close()}){
  Column(Modifier.fillMaxSize().sheetScroll(rememberScrollState()).padding(12.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
   if(sure)SheetSection("Leave the game?")
   SheetRow("Leave",{if(sure)j.leave() else ask(true)},Modifier.focusRequester(leave),ink=MygsColors.Danger)
   if(sure)SheetRow("Stay",{ask(false);leave.tryFocus()},Modifier.focusRequester(stay))
   SheetSection("Controller")
   picks.forEachIndexed{i,p->
    val current=i==at
    SheetRow(p.label,if(current)null else ({fallback(app,p.active)?.let{v->j.swap(p.active,v)};close()}),if(current)Modifier.focusRequester(first) else Modifier){
     if(current)Image(painterResource(R.drawable.ic_check),null,Modifier.size(16.dp),colorFilter=ColorFilter.tint(MygsColors.Accent))
    }
   }
  }
 }
}
