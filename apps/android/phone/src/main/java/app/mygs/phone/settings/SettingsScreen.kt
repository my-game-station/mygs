package app.mygs.phone.settings

import app.mygs.ui.R
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.draw.clip
import androidx.compose.ui.Alignment
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.runtime.snapshotFlow
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.pager.HorizontalPager
import app.mygs.phone.phoneFocus
import app.mygs.phone.TabStrip
import app.mygs.phone.StripTab
import app.mygs.phone.LocalBottomRoom
import app.mygs.phone.LocalUpright
import android.app.Activity
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import app.mygs.ui.BasicText
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.mygs.core.emulator.ExtensionPane
import app.mygs.core.emulator.extensionItemLock
import app.mygs.core.emulator.extensionRow
import app.mygs.core.emulator.extensionRowGone
import app.mygs.core.library.HostStatus
import app.mygs.core.panel.pageFeature
import app.mygs.core.settings.RowGroup
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.SettingInfo
import app.mygs.core.settings.extensionRows
import app.mygs.core.settings.extensionsQuiet
import app.mygs.core.settings.DescribedCache
import app.mygs.core.settings.DescribedSettings
import app.mygs.core.settings.bundledPage
import app.mygs.core.settings.deviceFacts
import app.mygs.core.settings.deviceReportRows
import app.mygs.core.settings.stepIndex
import app.mygs.core.settings.withChrome
import app.mygs.core.settings.advancedKey
import app.mygs.core.settings.withAdvanced
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.EntryFocus
import app.mygs.phone.tryFocus
import app.mygs.receiver.HapticSettings
import app.mygs.ui.MygsColors
import app.mygs.ui.Cue
import app.mygs.ui.InfoPane
import app.mygs.ui.LocalPageAssets
import app.mygs.ui.LocalSettingMenu
import app.mygs.ui.PageItemRow
import app.mygs.ui.PageSectionHeading
import app.mygs.ui.PlayingDisplayProbe
import app.mygs.ui.RailItem
import app.mygs.ui.SettingMenuHost
import app.mygs.ui.SettingSection
import app.mygs.ui.SpecControl
import app.mygs.ui.Strings
import app.mygs.ui.isLogo
import app.mygs.ui.lockedForPage
import app.mygs.ui.rememberPageAssets
import app.mygs.ui.res
import kotlin.math.roundToInt
import kotlinx.coroutines.launch
import app.mygs.phone.BuildConfig

private val RAIL_WIDTH=150.dp
private val INFO_WIDTH=190.dp
private val RAIL_OPEN=mutableStateOf(1f)
private val mainHandler by lazy{android.os.Handler(android.os.Looper.getMainLooper())}

/** Runs [on] when a finger goes down on the row, before the row itself sees the touch: the row the information column explains. */
private fun Modifier.touched(on:()->Unit)=pointerInput(Unit){
 awaitPointerEventScope{while(true){if(awaitPointerEvent(PointerEventPass.Initial).type==PointerEventType.Press)on()}}
}

/** The phone has no Library layout to choose; a host from before that still serves the row. */
internal fun withoutLayout(groups:List<RowGroup>)=groups.map{g->RowGroup(g.id,g.title,g.icon,g.rows.filter{it.key!="appearance.library_layout"},g.advanced)}

/**
 * Settings as on the TV, with the TV's controls: the categories as a rail on the left (tap one; LT
 * and RT step through them and stop at the ends; it never takes focus), the open category's rows
 * in the middle and the focused or last touched row's explanation on the right, with when a change
 * takes effect. A or a tap opens a choice's list, B and Back close it, then an extension's page,
 * then leave (through [app.mygs.phone.PhoneNav]). About is cards that scroll.
 */
@Composable
fun SettingsScreen(app:PhoneApp)=SettingMenuHost(Modifier.fillMaxSize()){
 val nav=app.nav;val s=app.settings
 val activity=LocalContext.current as Activity
 val sup=remember{PlayingDisplayProbe.support(activity,phone=true)}
 val hz=remember{PlayingDisplayProbe.refreshRates(activity)}
 val extensions=remember{ExtensionPane(app.model::pageFeature,app.model::submit,app.post,{app.cue(Cue.ERROR)},
  {ms,run->mainHandler.postDelayed({run()},ms)})}
 val menu=LocalSettingMenu.current
 val cat=settingsCategory(nav.settingsCat)
 var refocus by remember{mutableStateOf(0)}
 /** The group whose Advanced page is open in place of the category's rows; null on the category itself. */
 var advanced by remember{mutableStateOf<String?>(null)}
 /** The row the information column explains: the one last focused or touched. */
 // Read only by [FocusedInfo]: a focus move or a touch redraws the column, not the screen.
 val hint=remember{mutableStateOf<String?>(null)}
 val rowFocus=remember{HashMap<String,FocusRequester>()}
 fun row(k:String)=rowFocus.getOrPut(k){FocusRequester()}
 val about=remember{FocusRequester()}

 val online=app.model.views.filter{it.status==HostStatus.ONLINE}.map{it.host.id}
 // The host's Settings pages for this phone (host-described UI stage 1); the chrome rows stay drawn here.
 val bundle=remember{runCatching{activity.assets.open("settings/phone.json").bufferedReader().use{it.readText()}}.getOrNull()}
 val described=remember{DescribedSettings("phone",app.model::pageFeature,{app.model.views.filter{it.status==HostStatus.ONLINE}.map{it.host.id to it.host.name}},
  DescribedCache(activity.getSharedPreferences("settings_pages",android.content.Context.MODE_PRIVATE)),s,
  {deviceFacts(sup,hz.map{it.roundToInt()},false,s.lastCodec)},{id->bundledPage(bundle,id)},app.model::submit,app.post){key,_->when(key){
   "appearance.sounds"->{app.sounds.enabled=s.sounds;if(s.sounds)app.cue(Cue.CONFIRM)}
   "appearance.sound_volume"->app.sounds.volume=s.volume/100f
   "updates.check_host"->app.updates?.changeChecks(s.checkHostUpdates)
  }}}
 val served=cat.id.takeIf{cat!=Cat.EXTENSIONS&&cat!=Cat.ABOUT}
 // The language too: each has its own page.
 val upright=LocalUpright.current
 // Upright the neighbours are read too: a swipe shows them as it moves.
 LaunchedEffect(served,online,Strings.revision,upright){if(!upright)served?.let(described::load) else Cat.entries.filter{it!=Cat.EXTENSIONS&&it!=Cat.ABOUT}.sortedBy{kotlin.math.abs(it.ordinal-cat.ordinal)}.forEach{described.load(it.id)}}
 fun servedPage(id:String)=withChrome(withoutLayout(described.groups(id).orEmpty()),s,{v->s.changeAutoBitrate(v);described.changed(id,"streaming.bitrate")},
  // The pulse plays with the choices as they are now, as a game would.
  {app.player.haptics(HapticSettings(mode=s.haptics),ClientSettings.hapticGain(s.strength));app.player.testVibration()},if(BuildConfig.UPDATES)app.updates?.group()?.rows.orEmpty() else null)
 /** The rows of [c]; its Advanced page in their place while [open] names it. */
 fun groupsOf(c:Cat,open:String?)=withAdvanced(when(c){
  Cat.APP->servedPage(c.id)+deviceReportRows{PlayingDisplayProbe.copyDeviceReport(activity);app.cue(Cue.CONFIRM)}
  Cat.PICTURE,Cat.STREAMING,Cat.INPUT,Cat.STATS->servedPage(c.id)
  Cat.EXTENSIONS->extensionRows(extensions,{app.model.host(it)?.name?:""},"phone"){refocus++}
  Cat.ABOUT->emptyList()
 },open){g->advanced=g;hint.value=null;refocus++}
 val groups=groupsOf(cat,advanced)
 val rows=groups.flatMap{it.rows}
 val open=extensions.open
 val extensionPage=extensions.page
 val sections=extensions.panelSections()
 val pageKey=open?.let{extensionRow(it.target.hostId,it.target.id)}
 fun pageItemKey(sectionId:String,itemId:String)="$pageKey:$sectionId:$itemId"
 val pageInfo:Map<String,SettingInfo> = buildMap {
  for(section in sections)for(item in section.items){
   put(pageItemKey(section.id,item.id),SettingInfo(item.label,item.help.orEmpty()))
  }
 }
 LaunchedEffect(cat==Cat.EXTENSIONS,online){if(cat==Cat.EXTENSIONS)extensions.load(online){got->if(extensions.open==null&&extensionRowGone(hint.value,got))hint.value=null}}

 fun choose(c:Cat){if(c==cat)return;advanced=null;if(cat==Cat.EXTENSIONS)extensions.close();menu?.close(false);nav.settingsCat=c.id;hint.value=null;refocus++}
 /** LT and RT: the previous or next category; at an end nothing changes. */
 fun page(d:Int){val next=stepIndex(Cat.entries.size,cat.ordinal,d);if(next==null){app.cue(Cue.ERROR);return};app.cue(Cue.PAGE);choose(Cat.entries[next])}
 // Back leaves a group's Advanced page for its Advanced row, and an extension's page, before the tab.
 // Focus then returns to that extension's row (the remembered row, [hint]), not the first one.
 val hook=remember{{val o=extensions.open;val a=advanced;if(a!=null){hint.value=advancedKey(a);advanced=null;refocus++;true}else if(nav.settingsCat==Cat.EXTENSIONS.id&&o!=null){hint.value=extensionRow(o.target.hostId,o.extension.id);extensions.close();refocus++;true}else false}}
 DisposableEffect(Unit){nav.settingsBack=hook;onDispose{if(nav.settingsBack===hook)nav.settingsBack=null;extensions.close()}}
 // Keyboard mode: focus goes to the remembered row, else the first, on entry and after a category or an extension's
 // page changes; it is the screen's entry for the root rule too.
 val shown=rememberUpdatedState(cat to (rows.map{it.key}+pageInfo.keys))
 EntryFocus(key=refocus){
  val (c,keys)=shown.value
  val target=hint.value?.takeIf{it in keys}?:keys.firstOrNull()
  if(c==Cat.ABOUT)about.tryFocus() else target!=null&&row(target).tryFocus()
 }

 /** The rows of [c], or About's cards. Only the open category has its Advanced page and an extension's page; upright its neighbours stand beside it. */
 @Composable fun Category(c:Cat,modifier:Modifier){
  val here=c==cat
  if(c==Cat.ABOUT){
    val scroll=rememberScrollState();val scope=rememberCoroutineScope()
    // About's focus is its update button, or the page itself in a build without one: Up and Down scroll it, and Up at the top moves on to the tabs.
    AboutPane(app,sup,scroll,about,modifier.fillMaxHeight().onKeyEvent{e->
     val by=when(e.key){Key.DirectionDown->if(scroll.value<scroll.maxValue)scroll.viewportSize/2 else 0;Key.DirectionUp->if(scroll.value>0)-scroll.viewportSize/2 else 0;else->0}
     if(by!=0&&e.type==KeyEventType.KeyDown)scope.launch{scroll.animateScrollBy(by.toFloat())}
     by!=0
    }.then(if(app.updates==null)Modifier.focusRequester(about).focusable() else Modifier))
   } else {
    val shownGroups=if(here)groups else groupsOf(c,null)
    key(c,if(here)advanced else null,if(here)extensions.open?.extension?.id else null){
     // Padding inside the scroll area keeps the focused row's glow from being clipped.
     Column(modifier.fillMaxHeight().verticalScroll(rememberScrollState()).padding(if(upright)8.dp else 12.dp).padding(bottom=LocalBottomRoom.current),verticalArrangement=Arrangement.spacedBy(6.dp)){
      if(c==Cat.EXTENSIONS&&shownGroups.all{it.rows.isEmpty()}&&(!here||pageInfo.isEmpty()))BasicText(extensionsQuiet(app.model.views.isNotEmpty(),extensions,online),Modifier.padding(start=8.dp,top=12.dp),style=Phone.Caption)
      shownGroups.forEachIndexed{i,g->
       key(g.id){SettingSection(g.title,g.icon.res(),if(i==0)Modifier else Modifier.padding(top=10.dp),if(g.icon.isLogo())null else MygsColors.Muted)}
       g.rows.forEach{r->
        key(r.key){SpecControl(r,Modifier.touched{hint.value=r.key}.focusRequester(row(r.key)).onFocusChanged{if(it.isFocused)hint.value=r.key})}
       }
      }
      if(here&&open!=null&&extensionPage!=null){
       val host=open.target.hostId
       val hostOnline=app.model.online(host)
       CompositionLocalProvider(LocalPageAssets provides rememberPageAssets(app.art,host,extensionPage,sections,app.model.jobs(host),app.post)){
        sections.forEach{section->
         key(section.id){
          Column(Modifier.focusGroup(),verticalArrangement=Arrangement.spacedBy(6.dp)){
           PageSectionHeading(section)
           section.items.forEach{item->
            val key=pageItemKey(section.id,item.id)
            key(key){
             PageItemRow(item.lockedForPage(extensionItemLock(item,hostOnline)),extensionPage,
              Modifier.touched{hint.value=key}.focusRequester(row(key)).onFocusChanged{if(it.hasFocus)hint.value=key},
              onValue={extensions.change(open.target,section,item,it)},onPress={extensions.press(section,item){t,g,a->app.play(t,g,a)}})
            }
           }
          }
         }
        }
       }
      }
     }
    }
   }
  }
 val now=rememberUpdatedState(cat);val pick=rememberUpdatedState(::choose)

 Box(Modifier.fillMaxSize().onPreviewKeyEvent{e->
  // LT and RT step through the categories (docs/design.md); LB and RB stay the tabs'.
  if(e.key!=Key.ButtonL2&&e.key!=Key.ButtonR2||menu?.open!=null||!nav.settingsOpen)false
  else {if(e.type==KeyEventType.KeyDown&&e.nativeKeyEvent.repeatCount==0)page(if(e.key==Key.ButtonR2)1 else -1);true}
 }){
  if(!nav.settingsOpen)CategoryList(cat,upright){nav.settingsCat=it.id;nav.settingsOpen=true;hint.value=null;refocus++}
  else if(upright)Column(Modifier.fillMaxSize()){
   TabStrip(Cat.entries.map{c->StripTab(c.id,c.icon,c.label,c==cat){if(c!=cat)app.cue(Cue.PAGE);choose(c)}},Modifier.padding(horizontal=4.dp))
   val pager=rememberPagerState(cat.ordinal){Cat.entries.size}
   // The page a swipe is heading for is the open one; a tap or LT and RT bring its page.
   LaunchedEffect(pager){snapshotFlow{pager.targetPage}.collect{p->if(p!=now.value.ordinal){app.cue(Cue.PAGE);pick.value(Cat.entries[p])}}}
   LaunchedEffect(cat){if(pager.targetPage!=cat.ordinal)pager.animateScrollToPage(cat.ordinal)}
   // What the row last touched does: sideways it has a column of its own. Always as high, so nothing moves under the finger.
   if(cat!=Cat.ABOUT)UprightInfo(hint,rows.associate{it.key to it.info}+pageInfo,cat.about,extensions.note.takeIf{cat==Cat.EXTENSIONS})
   HorizontalPager(pager,Modifier.weight(1f).fillMaxWidth(),beyondViewportPageCount=0,key={Cat.entries[it].id}){p->Category(Cat.entries[p],Modifier.fillMaxWidth())}
  }
  else Row(Modifier.fillMaxSize().padding(vertical=6.dp),horizontalArrangement=Arrangement.spacedBy(12.dp)){
   // The rail: touch only. A controller changes the category with LT and RT, so focus never lands here.
   Column(Modifier.width(RAIL_WIDTH).fillMaxHeight().padding(top=2.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
    Cat.entries.forEach{c->RailItem(c.icon,c.label,"",home=false,selected=c==cat,open=RAIL_OPEN,modifier=Modifier.focusProperties{canFocus=false},cue=Cue.PAGE){choose(c)}}
   }
   Category(cat,Modifier.weight(1f))
   if(cat!=Cat.ABOUT)FocusedInfo(hint,rows.associate{it.key to it.info}+pageInfo,SettingInfo(if(cat==Cat.EXTENSIONS)extensions.open?.extension?.name?:"Your add-ons" else cat.label,cat.about),
     extensions.note.takeIf{cat==Cat.EXTENSIONS},Modifier.width(INFO_WIDTH).fillMaxHeight().padding(end=4.dp))
  }
 }
}

/**
 * Settings begins with its categories, each with what is in it: one under the other, upright and sideways
 * A controller starts on [last], the one last opened.
 */
@Composable
private fun CategoryList(last:Cat,upright:Boolean,open:(Cat)->Unit){
 val first=remember{FocusRequester()}
 EntryFocus(first)
 val edge=if(upright)4.dp else 12.dp
 Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(start=edge,end=edge,top=8.dp).padding(bottom=LocalBottomRoom.current),verticalArrangement=Arrangement.spacedBy(8.dp)){
  Cat.entries.forEach{c->Category(c,Modifier.fillMaxWidth().then(if(c==last)Modifier.focusRequester(first) else Modifier)){open(c)}}
 }
}
@Composable
private fun Category(c:Cat,modifier:Modifier,open:()->Unit)=
 Row(modifier.phoneFocus(open,grow=0.02f).clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Surface).heightIn(min=60.dp).padding(horizontal=14.dp,vertical=8.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(14.dp)){
  Icon(c.icon,21)
  Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(2.dp)){
   BasicText(c.label,style=Phone.Row.copy(fontWeight=FontWeight.SemiBold))
   BasicText(c.brief,style=Phone.Caption,maxLines=1,overflow=TextOverflow.Ellipsis)
  }
  Icon(R.drawable.ic_chevron_right,14)
 }

/** The explanation of the row in [hint], else [about], over an upright category; reading [hint] here keeps a touch to this line. */
@Composable
private fun UprightInfo(hint:androidx.compose.runtime.State<String?>,info:Map<String,SettingInfo>,about:String,note:String?)=
 Box(Modifier.fillMaxWidth().height(52.dp).padding(horizontal=12.dp),contentAlignment=Alignment.CenterStart){
  val row=info[hint.value]
  BasicText(note?:row?.let{r->(listOf(r.text)+r.facts.map{(name,value)->"$name: $value"}).filter{it.isNotEmpty()}.joinToString(" · ")}?.ifEmpty{null}?:about,style=Phone.Caption,maxLines=3,overflow=TextOverflow.Ellipsis)
 }

/** The information column for the row in [hint], else [fallback]; reading [hint] here keeps a focus move to this column. */
@Composable
private fun FocusedInfo(hint:androidx.compose.runtime.State<String?>,info:Map<String,SettingInfo>,fallback:SettingInfo,note:String?,modifier:Modifier)=
 InfoPane(info[hint.value]?:fallback,note,modifier)
