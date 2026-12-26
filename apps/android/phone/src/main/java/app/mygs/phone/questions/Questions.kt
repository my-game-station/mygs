package app.mygs.phone.questions

import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.safeDrawing
import app.mygs.phone.PageTop
import app.mygs.phone.LocalUpright
import android.os.SystemClock
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.core.art.ArtKind
import app.mygs.core.asks.AskReads
import app.mygs.core.asks.AskToast
import app.mygs.core.asks.HostAsk
import app.mygs.core.asks.HostNotice
import app.mygs.core.asks.JoinAsk
import app.mygs.core.asks.NoticeOpens
import app.mygs.core.updates.updateTitle
import app.mygs.core.group.GroupStatus
import app.mygs.core.group.Screen
import app.mygs.core.library.Game
import app.mygs.phone.DialogFocus
import app.mygs.phone.Motion
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.R
import app.mygs.phone.Route
import app.mygs.phone.devices.NameGroupDialog
import app.mygs.phone.devices.RequestDialog
import app.mygs.phone.dialogKeys
import app.mygs.phone.phoneFocus
import app.mygs.phone.sheetScroll
import app.mygs.ui.ArtShape
import app.mygs.ui.MygsColors
import app.mygs.ui.AskCard
import app.mygs.ui.CardButton
import app.mygs.ui.BasicText
import app.mygs.ui.Cue
import app.mygs.ui.PadKeysInDialog
import app.mygs.ui.QuestionContent
import app.mygs.ui.SettingIcon
import app.mygs.ui.SettingMenuHost
import app.mygs.ui.ageText
import app.mygs.ui.askButtons
import app.mygs.ui.askFrom
import app.mygs.ui.askTitle
import app.mygs.ui.group.approverTitle
import app.mygs.ui.group.invitedTitle
import app.mygs.ui.joinButtons
import app.mygs.ui.rememberArt
import app.mygs.ui.tap
import app.mygs.ui.tr
import kotlinx.coroutines.delay
import app.mygs.phone.FrostedPage
import app.mygs.phone.SHEET_EDGE
import app.mygs.phone.solid
import app.mygs.core.pads.padFamily
import app.mygs.ui.group.invitedLine
import app.mygs.phone.Fields
import app.mygs.ui.R as MygsR

/** How long a question's toast stays (docs/design.md section 6: needs-you items). */
internal const val TOAST_MS=10_000L
/** How long the toast of a newer version stays (the same section: events). */
private const val EVENT_MS=6_000L
/** A card in the toast and in the list. */
private val CARD=360.dp

/** The request the group's screen shows, as the toast and the list name it. */
internal fun joinAsk(screen:Screen,status:GroupStatus?):JoinAsk? =when(screen){
 is Screen.Approving->JoinAsk(screen.request,approverTitle(screen.name,status?.group?.name),status?.group?.let{"${it.name} group"}.orEmpty())
 is Screen.Invited->JoinAsk(screen.request,invitedTitle(screen),screen.from)
 else->null
}

/** The Select mark of a controller [family] ([padFamily]). */
internal fun selectMark(family:String)=when(family){
 "dualsense","dualsense_edge"->R.drawable.pad_ps_select
 "dualshock4"->R.drawable.pad_ps4_select
 "switch_pro"->R.drawable.pad_switch_select
 "steam"->R.drawable.pad_steam_select
 else->R.drawable.pad_xbox_select
}

/** Reads the hosts' questions and notifications while the app is in front, and hands on the group's request. Nothing is read during play. */
@Composable
fun QuestionReads(app:PhoneApp){
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 LaunchedEffect(Unit){lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){
  app.askReads.front()
  while(true){delay(AskReads.EVERY_MS);app.askReads.tick()}
 }}
 // A host that comes online, as all do a moment after a start, is read at once.
 val online=app.onlineHosts().map{it.first}
 LaunchedEffect(online){if(lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))app.askReads.tick()}
 val join=joinAsk(app.group.screen,app.group.status)
 LaunchedEffect(join){app.asks.joins(join)}
}

/** The windows over the launcher's screens: the notifications, a question, a join request's numbers. The toast has its own place ([QuestionToast]). */
@Composable
fun QuestionWindows(app:PhoneApp){
 val asks=app.asks
 if(asks.listed)NoticesSheet(app)
 asks.window?.let{a->key(a.key){QuestionWindow(app,a)}}
 if(asks.numbers)JoinNumbers(app)
}

/**
 * The toast under the bell: one question or join request for [TOAST_MS], or a newer version of the app once nothing asks. It grows out of the bell and goes back to it,
 * takes taps and never a controller's focus: Select opens the notifications, where its card then is.
 */
@Composable
fun BoxScope.QuestionToast(app:PhoneApp){
 val asks=app.asks
 LaunchedEffect(asks.listed){if(asks.listed)app.updateToast=null}
 // The version, when it is about the app itself.
 val shown:Any?=asks.toast?:app.updateToast.takeIf{!app.playing&&asks.window==null&&!asks.numbers}
 val id=when(shown){is AskToast.Question->shown.ask.key;is AskToast.Join->shown.ask.request;else->shown}
 // Its time counts only while the app is in front; coming back starts it again.
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 LaunchedEffect(id){if(id!=null)lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){if(shown is String){delay(EVENT_MS);app.updateToast=null} else {delay(TOAST_MS);asks.toastLeft()}}}
 val bell=TransformOrigin(if(LocalLayoutDirection.current==LayoutDirection.Rtl)0f else 1f,0f)
 val still=app.settings.reducedMotion
 AnimatedContent(shown,Modifier.align(Alignment.TopEnd).padding(top=(if(LocalUpright.current)Phone.HeadHeight else Phone.TopBarHeight)+6.dp),contentKey={id},label="toast",transitionSpec={
  val grow=if(still)EnterTransition.None else scaleIn(Motion.peer(),0.3f,bell);val shrink=if(still)ExitTransition.None else scaleOut(Motion.peer(),0.3f,bell)
  fadeIn(if(still)Motion.micro() else Motion.peer())+grow togetherWith fadeOut(if(still)Motion.micro() else Motion.peer())+shrink using null
 }){t->
  if(t!=null)Box(Modifier.width(CARD).pointerInput(Unit){detectTapGestures{}}){
   val quiet:(Int)->Modifier={Modifier.focusProperties{canFocus=false}}
   val family=app.padFamily?.takeIf{LocalInputModeManager.current.inputMode==InputMode.Keyboard}
   val hint:(@Composable androidx.compose.foundation.layout.RowScope.()->Unit)?=family?.let{f->{
    Image(painterResource(selectMark(f)),null,Modifier.size(20.dp));BasicText("Answer",style=Phone.Hint)
   }}
   when(t){
    is AskToast.Question->Card(app,t.ask,quiet,hint)
    is AskToast.Join->AskCard(t.ask.from,null,t.ask.title,joinButtons(asks::openNumbers),button=quiet,hint=hint)
    is String->AskCard("MyGS",null,updateTitle(t),listOf(CardButton("Update",filled=true,app::startUpdate)),button=quiet)
   }
  }
 }
}

@Composable
private fun Card(app:PhoneApp,a:HostAsk,button:(Int)->Modifier,hint:(@Composable androidx.compose.foundation.layout.RowScope.()->Unit)?=null){
 val asks=app.asks
 val now=remember(a.key,asks.listed){System.currentTimeMillis()}
 AskCard(askFrom(a),ageText(a.ask.created,now),askTitle(a),askButtons(a,fill=true,{asks.openWindow(a)}){asks.answer(a,it)},
  error=asks.error(a),busy=asks.sending(a),button=button,hint=hint)
}

/** The copy a question is about, for its cover. */
private fun gameOf(app:PhoneApp,a:HostAsk):Game? =a.ask.game?.let{id->app.model.titles.firstNotNullOfOrNull{t->t.copies.firstOrNull{it.hostId==a.hostId&&it.id==id}}}

/** One question in the sheet Close game and Download use. The close mark, a tap outside, B and Back leave it open on its host. */
@Composable
private fun QuestionWindow(app:PhoneApp,a:HostAsk){
 val asks=app.asks
 fun close(){val list=app.nav.menuClose;if(list!=null){app.nav.menuClose=null;list(true)} else asks.closeWindow()}
 Dialog(onDismissRequest=::close,properties=DialogProperties(usePlatformDefaultWidth=false)){
  PadKeysInDialog()
  val first=remember{FocusRequester()}
  key(a.ask.revision){DialogFocus(first)}
  SettingMenuHost(Modifier.fillMaxSize()){
   // Upright a question stands in the middle, as on the PC and the TV.
   val upright=LocalUpright.current
   Box(Modifier.fillMaxSize().tap(Cue.BACK,asks::closeWindow).padding(if(upright)16.dp else 0.dp),if(upright)Alignment.Center else Alignment.BottomCenter){
    Column(Modifier.widthIn(max=560.dp).fillMaxWidth().clip(if(upright)RoundedCornerShape(Phone.CardRadius) else RoundedCornerShape(topStart=20.dp,topEnd=20.dp)).background(MygsColors.Surface)
     .pointerInput(Unit){detectTapGestures{}}.dialogKeys(::close).verticalScroll(rememberScrollState()).padding(start=16.dp,end=16.dp,top=14.dp,bottom=22.dp)){
     val game=gameOf(app,a)
     QuestionContent(a,first,asks.error(a),asks.sending(a),asks::closeWindow,game?.let{g->{
      val cover=rememberArt(app.art,g,ArtKind.COVER,240,app.post)
      Box(Modifier.size(54.dp,72.dp).clip(ArtShape).background(MygsColors.Raised)){
       cover?.let{Image(it,null,Modifier.fillMaxSize(),contentScale=ContentScale.Crop)}
      }
     }},title=Phone.ItemTitle){choice,values->asks.answer(a,choice,values)}
    }
   }
  }
 }
}

/** The join request's window: two alone devices name the group first, then the three numbers. Closing it leaves the request waiting. */
@Composable
private fun JoinNumbers(app:PhoneApp){
 val group=app.group;val close=app.asks::closeNumbers
 when(val s=group.screen){
  is Screen.Approving->{
   var name by remember(s.request){mutableStateOf(s.groupNameField)}
   var named by remember(s.request){mutableStateOf(s.groupNameField==null)}
   val n=name
   if(!named&&n!=null)NameGroupDialog(n,{name=it},close){named=true}
   else RequestDialog(approverTitle(s.name,group.status?.group?.name),null,s.choices,s.request,close,{group.pick(it,name)},secondsLeft=s.secondsLeft)
  }
  is Screen.Invited->RequestDialog(invitedTitle(s),invitedLine(s),s.choices,s.request,close,{group.pick(it)},secondsLeft=s.secondsLeft)
  else->{}
 }
}

/**
 * The notifications, from the bell or Select: what waits for an answer first, newest on top, then the hosts' events.
 * Every online host is in the one list and each card names its own. In its own window, so closing it
 * gives a controller's focus back where it was. Select, B, Back or a tap outside close it.
 */
@Composable
private fun NoticesSheet(app:PhoneApp){
 val asks=app.asks;val close=asks::closeList
 Dialog(onDismissRequest=close,properties=DialogProperties(usePlatformDefaultWidth=false,decorFitsSystemWindows=false)){
  PadKeysInDialog()
  // The page behind has the sheets' own frost and dim.
  val window=(LocalView.current.parent as? DialogWindowProvider)?.window
  LaunchedEffect(window){window?.setDimAmount(0f)}
  val density=LocalDensity.current;val cut=WindowInsets.displayCutout
  val side=with(density){maxOf(cut.getLeft(density,LayoutDirection.Ltr),cut.getRight(density,LayoutDirection.Ltr)).toDp()}
  val first=remember{FocusRequester()}
  val join=asks.join;val open=asks.open;val events=app.notices.items
  var inside by remember{mutableStateOf(false)}
  val keys=listOfNotNull(join?.request)+open.map{it.key}+events.map{it.key}
  // An answered or dismissed card takes the focus with it: back to the first one. Never while a card has it.
  key(keys,inside){if(!inside)DialogFocus(first)}
  val keyed=Modifier.onPreviewKeyEvent{e->if(e.key!=Key.ButtonSelect)false else {if(e.type==KeyEventType.KeyUp){app.cue(Cue.BACK);close()};true}}.dialogKeys(close)
  @Composable fun ClearAll(){
   if(events.any{!it.needsYou})Box(Modifier.phoneFocus(app.notices::clear).clip(RoundedCornerShape(Phone.ControlRadius)).height(36.dp).padding(horizontal=8.dp),Alignment.Center){
    BasicText("Clear all",style=Phone.Caption.copy(color=MygsColors.Accent))
   }
  }
  @Composable fun Notices(modifier:Modifier)=Column(modifier.onFocusChanged{inside=it.hasFocus}.focusGroup()){
    if(LocalUpright.current)PageTop("Notifications",modifier=Modifier.padding(horizontal=8.dp),onBack=close){ClearAll()}
    else Row(Modifier.fillMaxWidth().height(40.dp).padding(start=16.dp,end=8.dp),verticalAlignment=Alignment.CenterVertically){
     BasicText("Notifications",Modifier.weight(1f),style=Phone.ScreenTitle)
     ClearAll()
    }
    Column(Modifier.weight(1f).fillMaxWidth().sheetScroll(rememberScrollState()).padding(start=12.dp,end=12.dp,top=4.dp,bottom=12.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){
     val now=remember{System.currentTimeMillis()}
     if(keys.isEmpty())Box(Modifier.fillMaxWidth().focusRequester(first).focusable().padding(vertical=32.dp),Alignment.Center){BasicText("No notifications",style=Phone.Row.copy(color=MygsColors.Muted))}
     if(join!=null)key(join.request){AskCard(join.from,null,join.title,joinButtons(asks::openNumbers),button={Modifier.focusRequester(first)})}
     open.forEachIndexed{i,a->key(a.key){
      val at=if(a.ask.inPlace)a.ask.question?.first?:0 else 0
      Card(app,a,{b->if(i==0&&join==null&&b==at)Modifier.focusRequester(first) else Modifier})
     }}
     events.forEachIndexed{i,n->key(n.key){
      EventCard(app,n,now,if(i==0&&join==null&&open.none{it.ask.question!=null})Modifier.focusRequester(first) else Modifier)
     }}
    }
  }
  // Upright a page of its own, as the panels are there.
  if(LocalUpright.current)Box(Modifier.fillMaxSize().then(keyed)){
   Fields()
   Notices(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing).padding(horizontal=4.dp))
  }
  else FrostedPage(Modifier.tap(Cue.BACK,close).then(keyed)){
   Notices(Modifier.align(Alignment.CenterEnd).padding(end=side+Phone.EdgeX).fillMaxHeight().width(CARD+24.dp).padding(vertical=6.dp)
    .solid(SHEET_EDGE).pointerInput(Unit){detectTapGestures{}})
  }
 }
}

/** A host's event: what happened, its action when this phone has one, and a close mark. What needs the owner has no close mark. */
@Composable
private fun EventCard(app:PhoneApp,n:HostNotice,now:Long,modifier:Modifier){
 val shape=RoundedCornerShape(Phone.CardRadius)
 val act:(()->Unit)?=when(n.opens){
  NoticeOpens.DEVICES->{{app.asks.closeList();app.go(Route.Devices)}}
  NoticeOpens.TRY->{{app.notices.tryNext(n)}}
  NoticeOpens.UPDATE->{{app.asks.closeList();app.startUpdate()}}
  null->null
 }
 Row(Modifier.fillMaxWidth().background(MygsColors.Raised,shape).then(if(n.needsYou)Modifier.border(1.dp,MygsColors.Accent.copy(alpha=0.7f),shape) else Modifier),verticalAlignment=Alignment.CenterVertically){
  Row(modifier.weight(1f).phoneFocus(act,grow=0f).heightIn(min=Phone.RowHeight).padding(12.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
   val (icon,ink)=when(n.severity){"error"->MygsR.drawable.ic_shield_alert to MygsColors.Danger;"warning"->MygsR.drawable.ic_shield_alert to MygsColors.Warn;else->(if(n.job)MygsR.drawable.ic_download else MygsR.drawable.ic_info) to MygsColors.Muted}
   SettingIcon(icon,20.dp,ink)
   Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(3.dp)){
    BasicText("${n.host} · ${ageText(n.time,now)}",style=Phone.Caption,maxLines=1,overflow=TextOverflow.Ellipsis)
    BasicText(n.title,style=Phone.Row,maxLines=2,overflow=TextOverflow.Ellipsis)
    if(n.body.isNotBlank())BasicText(n.body,style=Phone.Caption,maxLines=2,overflow=TextOverflow.Ellipsis)
    if(act!=null)BasicText(when(n.opens){NoticeOpens.TRY->"Try";NoticeOpens.UPDATE->"Update";else->"Open"},style=Phone.Caption.copy(color=MygsColors.Accent))
   }
  }
  if(!n.needsYou)Box(Modifier.size(Phone.RowHeight).semantics{contentDescription=tr("Dismiss")}.phoneFocus({app.notices.dismiss(n)},cue=Cue.BACK),Alignment.Center){SettingIcon(MygsR.drawable.ic_x,16.dp)}
  else Spacer(Modifier.width(12.dp))
 }
}

/** A game page's open question, over its buttons: its title, and Answer opens the window. */
@Composable
fun GameQuestion(app:PhoneApp,a:HostAsk){
 val shape=RoundedCornerShape(Phone.ControlRadius)
 Row(Modifier.widthIn(max=480.dp).fillMaxWidth().phoneFocus({app.asks.openWindow(a)},grow=0.02f).clip(shape).background(MygsColors.Raised).border(1.dp,MygsColors.Accent.copy(alpha=0.7f),shape)
  .height(Phone.RowHeight).padding(horizontal=12.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)){
  SettingIcon(MygsR.drawable.ic_bell,16.dp,MygsColors.Accent)
  BasicText(askTitle(a),Modifier.weight(1f),style=Phone.Row,maxLines=1,overflow=TextOverflow.Ellipsis)
  if(a.ask.question!=null)BasicText("Answer",style=Phone.Row.copy(color=MygsColors.Accent,fontWeight=FontWeight.SemiBold))
 }
}
