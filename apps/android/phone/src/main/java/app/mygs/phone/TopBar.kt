package app.mygs.phone

import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import app.mygs.ui.tr
import androidx.compose.foundation.Image
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.layout.SubcomposeLayout
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.text.font.FontWeight
import app.mygs.core.library.Filters
import app.mygs.phone.downloads.jobsAtWork
import app.mygs.core.library.libraryFilters
import app.mygs.ui.MygsColors
import app.mygs.ui.RING_ROOM
import app.mygs.ui.Cue
import app.mygs.ui.R

private fun Route.label()=when(this){Route.Devices->"Devices";Route.Downloads->"Downloads";Route.Settings->"Settings";else->"Library"}
private fun Route.icon()=when(this){Route.Devices->R.drawable.ic_devices;Route.Downloads->R.drawable.ic_download;Route.Settings->R.drawable.ic_settings;else->R.drawable.ic_library}

/** The phone is held upright: every page has its upright layout. A window that is no wider than high counts, whatever the phone does. */
val LocalUpright=compositionLocalOf{false}
/** What the floating bar covers at the bottom of a page: a list ends above it. */
val LocalBottomRoom=compositionLocalOf{0.dp}
/** The floating bar's height and how far it floats over the edge. */
private val BAR=58.dp
private val BAR_FLOAT=12.dp
/** The room a list leaves for the bar, over the system's own bar. */
val BAR_ROOM=BAR+BAR_FLOAT*2

/** The tabs as icons, the open one with its name. [bar]: in the upright bar, larger, a job count on the icon's corner. */
@Composable
private fun Tabs(app:PhoneApp,active:Route,tabFocus:Map<Route,FocusRequester>,bar:Boolean){
 val nav=app.nav
 val searching=!bar&&active==Route.Library&&app.searching
 // Back or LB/RB changed the page while focus was on the bar: focus follows the active tab.
 LaunchedEffect(active){if(nav.inTabs)tabFocus.getValue(active).tryFocus()}
 Row(Modifier.onFocusChanged{nav.inTabs=it.hasFocus},horizontalArrangement=Arrangement.spacedBy(if(bar)2.dp else RING_ROOM*2),verticalAlignment=Alignment.CenterVertically){
  TABS.forEach{t->
   val selected=t==active
   val ink=if(selected)MygsColors.Foreground else MygsColors.Muted
   // A controller moving along the tabs switches the page as each is focused, focus staying on the bar (as the TV);
   // A on the open tab goes into its page. A tap switches too.
   val tab=Modifier.focusRequester(tabFocus.getValue(t)).onFocusChanged{if(it.isFocused&&nav.top!=t){app.cue(Cue.PAGE);app.go(t)}}
    .onPreviewKeyEvent{e->if(e.key==Key.ButtonA&&nav.top==t){if(e.type==KeyEventType.KeyUp)app.enter();true}else false}
   // A pointer over a tab shows its name too. The open search field takes the names' room.
   val over=remember{MutableInteractionSource()}
   val hovered by over.collectIsHoveredAsState()
   val name=!searching&&(selected||hovered)
   val look=Modifier.hoverable(over).semantics{if(!name)contentDescription=tr(t.label())}.background(if(selected)Color.White.copy(alpha=OPEN_TAB) else Color.Transparent)
   val press={if(nav.top!=t)app.go(t)};val cue=if(selected)Cue.NAVIGATE else Cue.PAGE
   // How many jobs are at work, as on the PC, and a newer version of the app; the open page lists them.
   val count=if(t==Route.Downloads&&!selected)jobsAtWork(app.model.views)+(if(app.updates?.row()!=null)1 else 0) else 0
   if(bar)Row(Modifier.height(44.dp).widthIn(min=52.dp).then(tab).phoneFocus(press,TAB_RADIUS,cue=cue).clip(RoundedCornerShape(TAB_RADIUS)).then(look).padding(horizontal=14.dp),
    Arrangement.spacedBy(8.dp,Alignment.CenterHorizontally),Alignment.CenterVertically){
    Counted(count){Icon(t.icon(),ink,22.dp)}
    if(name)BasicText(t.label(),style=Phone.Row.copy(color=ink,fontWeight=FontWeight.SemiBold),maxLines=1)
   }
   else Chip(look,focus=tab,onClick=press,cue=cue){
    Icon(t.icon(),ink)
    if(count>0)BasicText(count.toString(),style=Phone.Hint.copy(color=MygsColors.Accent,fontWeight=FontWeight.Bold))
    if(name)BasicText(t.label(),style=Phone.Caption.copy(color=ink))
   }
  }
 }
}
private val TAB_RADIUS=12.dp

/** [content] with a small number on its upper end corner. */
@Composable
private fun Counted(count:Int,content:@Composable ()->Unit)=Box{
 content()
 if(count>0)Box(Modifier.align(Alignment.TopEnd).offset(8.dp,(-7).dp).defaultMinSize(16.dp,16.dp).clip(CircleShape).background(MygsColors.Accent).padding(horizontal=4.dp),Alignment.Center){
  BasicText(count.toString(),style=Phone.Hint.copy(fontSize=10.sp,color=MygsColors.OnAccent,fontWeight=FontWeight.Bold))
 }
}

/** The open page's tools, and last on every page the notifications, with how many wait for an answer. */
@Composable
private fun Tools(app:PhoneApp,active:Route){
 Row(horizontalArrangement=Arrangement.spacedBy(if(LocalUpright.current)8.dp else RING_ROOM*2),verticalAlignment=Alignment.CenterVertically){
  if(active==Route.Library)LibraryTools(app)
  if(active==Route.Devices)DevicesTools(app)
  val waiting=app.asks.waiting+app.notices.items.count{it.needsYou}
  Tool(R.drawable.ic_bell,"Notifications",waiting>0,count=waiting,onClick=app.asks::openList)
 }
}

/** One tool: a chip in the bar sideways, a round button beside the page's name upright. [on] in the accent. */
@Composable
private fun Tool(icon:Int,label:String,on:Boolean=false,focus:Modifier=Modifier,count:Int=0,onClick:()->Unit){
 val ink=if(on)MygsColors.Accent else MygsColors.Muted
 if(LocalUpright.current)Box(Modifier.size(44.dp).then(focus).phoneFocus(onClick,22.dp).semantics{contentDescription=tr(label)}.padding(2.dp).clip(CircleShape).background(Color.White.copy(alpha=0.08f)),Alignment.Center){
  Counted(count){Icon(icon,if(on)ink else MygsColors.Foreground,20.dp)}
 }
 else Chip(Modifier.semantics{contentDescription=tr(label)},focus=focus,onClick=onClick){
  Icon(icon,ink)
  if(count>0)BasicText(count.toString(),style=Phone.Caption.copy(color=MygsColors.Accent))
 }
}

/** The compact bar on every main screen, sideways: the MyGS logo, the tabs centred, then the open page's tools and the bell. */
@Composable
fun TopBar(app:PhoneApp,active:Route){
 val tabFocus=remember{TABS.associateWith{FocusRequester()}}
 SubcomposeLayout(Modifier.fillMaxWidth().height(Phone.TopBarHeight)
  // Up into the bar lands on the open tab, never on the nearest chip; Down leaves it for the page's entry item.
  .focusProperties{onEnter={if(requestedFocusDirection==FocusDirection.Up)tabFocus.getValue(active).tryFocus()}}.focusGroup()
  .onPreviewKeyEvent{e->e.key==Key.DirectionDown&&e.type==KeyEventType.KeyDown&&app.enter()}){c->
  val loose=c.copy(minWidth=0,minHeight=0)
  val gap=(RING_ROOM*2).roundToPx()
  val logo=subcompose("logo"){Image(painterResource(R.drawable.mygs_logo),"MyGS",Modifier.height(16.dp))}.first().measure(loose)
  val tools=subcompose("tools"){Tools(app,active)}.first().measure(loose)
  val tabs=subcompose("tabs"){Tabs(app,active,tabFocus,bar=false)}.first().measure(loose)
  layout(c.maxWidth,c.maxHeight){
   logo.placeRelative(0,(c.maxHeight-logo.height)/2)
   tools.placeRelative(c.maxWidth-tools.width,(c.maxHeight-tools.height)/2)
   tabs.placeRelative(tabsX(c.maxWidth,tabs.width,logo.width+gap,c.maxWidth-tools.width-gap),(c.maxHeight-tabs.height)/2)
  }
 }
}

/** The top of a main page, upright: its name, then its tools and the bell. The open search takes the name's place. */
@Composable
fun PageHead(app:PhoneApp,active:Route)=
 Row(Modifier.fillMaxWidth().height(Phone.HeadHeight).focusGroup().onPreviewKeyEvent{e->e.key==Key.DirectionDown&&e.type==KeyEventType.KeyDown&&app.enter()},
  Arrangement.spacedBy(8.dp),Alignment.CenterVertically){
  if(active==Route.Settings&&app.nav.settingsOpen)BackButton{app.back()}
  if(active==Route.Library&&app.searching)SearchField(app,Modifier.weight(1f).height(40.dp))
  else BasicText(active.label(),Modifier.weight(1f).padding(start=4.dp),style=Phone.PageTitle,maxLines=1,overflow=TextOverflow.Ellipsis)
  Tools(app,active)
 }

/** The bar at the bottom of every main page, upright: the tabs, floating over the page. */
@Composable
fun BoxScope.BottomBar(app:PhoneApp,active:Route){
 val tabFocus=remember{TABS.associateWith{FocusRequester()}}
 val shape=RoundedCornerShape(20.dp)
 Box(Modifier.align(Alignment.BottomCenter).navigationBarsPadding().padding(bottom=BAR_FLOAT).shadow(14.dp,shape).clip(shape).background(MygsColors.Surface).border(1.dp,SHEET_EDGE,shape)
  // Taps between the tabs do not reach the page under it.
  .pointerInput(Unit){detectTapGestures{}}.height(BAR).padding(horizontal=8.dp)
  .focusProperties{onEnter={if(requestedFocusDirection==FocusDirection.Down)tabFocus.getValue(active).tryFocus()}}.focusGroup()
  .onPreviewKeyEvent{e->e.key==Key.DirectionUp&&e.type==KeyEventType.KeyDown&&app.enter()},Alignment.Center){Tabs(app,active,tabFocus,bar=true)}
}

/** White behind the open tab, as in the launcher's bar. */
private const val OPEN_TAB=0.15f

/** The tabs' left edge: centred in [width], moved aside only when the logo (ending at [from]) or the tools (from [to]) would overlap. */
internal fun tabsX(width:Int,tabs:Int,from:Int,to:Int):Int=((width-tabs)/2).coerceAtMost(to-tabs).coerceAtLeast(from)

@Composable
private fun LibraryTools(app:PhoneApp){
 // Narrower on a small phone, where the tabs need the rest.
 if(app.searching&&!LocalUpright.current)SearchField(app,Modifier.width(if(LocalConfiguration.current.screenWidthDp<700)120.dp else 160.dp).height(26.dp))
 Tool(R.drawable.ic_search,"Search",app.searching){app.searching=!app.searching;if(!app.searching)app.query=""}
 val narrowed=libraryFilters!=Filters()
 Tool(R.drawable.ic_sliders_horizontal,"Filter & sort",narrowed,Modifier.focusRequester(app.filterChip)){app.filterByChip=true;app.filterOpen=true}
}

/** Add device, in a group only (alone, the page lists who is near), and More: rename this device or the group, and leave it. */
@Composable
private fun DevicesTools(app:PhoneApp){
 val inGroup=app.group.status?.group!=null
 if(inGroup)Tool(R.drawable.ic_plus,"Add device"){app.nav.addOpen=true;app.group.nearby()}
 Tool(R.drawable.ic_ellipsis,"More"){app.nav.devicesMore=true}
}

@Composable
private fun SearchField(app:PhoneApp,modifier:Modifier){
 val focus=remember{FocusRequester()}
 val manager=LocalFocusManager.current
 LaunchedEffect(Unit){runCatching{focus.requestFocus()}}
 Box(modifier.clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).padding(horizontal=8.dp),contentAlignment=Alignment.CenterStart){
  BasicTextField(app.query,{app.query=it},Modifier.fillMaxWidth().focusRequester(focus),singleLine=true,
   textStyle=Phone.Caption.copy(color=MygsColors.Foreground),cursorBrush=SolidColor(MygsColors.Accent),
   keyboardOptions=KeyboardOptions(imeAction=ImeAction.Search),keyboardActions=KeyboardActions(onSearch={manager.clearFocus()}))
  if(app.query.isEmpty())BasicText("Search",style=Phone.Caption)
 }
}

@Composable
private fun Chip(modifier:Modifier=Modifier,focus:Modifier=Modifier,onClick:()->Unit,cue:Cue=Cue.CONFIRM,content:@Composable ()->Unit){
 // Inset by the ring's room so a focused chip's ring stays inside the bar and off its neighbours.
 Row(Modifier.fillMaxHeight().padding(vertical=RING_ROOM+1.dp).then(focus).phoneFocus(onClick,cue=cue).clip(RoundedCornerShape(Phone.ControlRadius)).then(modifier).padding(horizontal=8.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){content()}
}

@Composable
private fun Icon(id:Int,tint:Color,size:Dp=16.dp){Image(painterResource(id),null,Modifier.size(size),colorFilter=ColorFilter.tint(tint))}
