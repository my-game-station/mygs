package app.mygs.receiver.tv

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.size
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.util.lerp
import app.mygs.ui.R
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.roundToInt
import app.mygs.core.emulator.*
import app.mygs.core.library.*
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.ui.*
import app.mygs.receiver.BuildConfig
import app.mygs.ui.Strings

/** The categories with the desktop's icons and card lines; hosting, input, downloads and compatibility belong to a host. */
private enum class Cat(val id:String,val label:String,val icon:Int,val summary:String,val about:String){
 HOME("home","Home",R.drawable.ic_tv,"Start, rows, clock and hidden apps","How Home opens and what it shows on this TV."),
 APP("app","App",R.drawable.ic_palette,"Look, feel and interface sounds","Motion and interface sounds on this TV."),
 PICTURE("picture","Picture",R.drawable.ic_monitor,"Resolution, frame rate and HDR","What this TV asks a host to send."),
 STREAMING("streaming","Streaming",R.drawable.ic_radio,"Video, audio and delivery","How a game reaches this TV."),
 EXTENSIONS("extensions","Add-ons",R.drawable.ic_package,"Each host's add-ons and their settings","Choose an add-on to adjust this TV's settings."),
 ABOUT("about","About",R.drawable.ic_info,"Version and information",""),
}

/** How soon after a direction key Settings opening counts as moving along the tab bar. */
private const val TAB_MOVE_MS=400L
/** The categories this app shows: Home is MyGS Launcher's alone. */
private val CATS=categories(BuildConfig.LAUNCHER)
private fun categories(launcher:Boolean)=Cat.entries.filter{it!=Cat.HOME||launcher}
/** The categories' ids in order: Home only in MyGS Launcher, no Controller (its values are fixed on the TV). */
internal fun categoryIds(launcher:Boolean)=categories(launcher).map{it.id}

private const val SCREEN="settings"

/**
 * Every row the system search can find: this TV's own categories (not the hosts' extensions or About). A row on a
 * group's Advanced page lands on that group's Advanced row.
 */
fun settingHits(app:TvApp,activity:android.app.Activity,described:DescribedSettings=tvDescribed(app,activity).also{d->SERVED_PAGES.forEach(d::load)}):List<SettingHit>{
 fun rows(c:Cat):List<RowGroup> =when(c){
  Cat.HOME->homePage(app,activity,emptyMap())
  Cat.APP->appPage(app,described){}
  Cat.PICTURE->servedPage(app,described,"picture")
  Cat.STREAMING->servedPage(app,described,"streaming")
  else->emptyList()
 }
 return CATS.flatMap{c->rows(c).flatMap{g->g.rows.map{SettingHit(c.id,c.label,it.key,it.info.title)}+g.advanced.map{SettingHit(c.id,c.label,advancedKey(g.id),it.info.title)}}}+
  if(BuildConfig.LAUNCHER)listOf(ANDROID_HIT) else emptyList()
}
private const val ANCHOR="anchor"
/** MyGS Launcher's entry for Android's own settings, above the categories. */
private const val ANDROID="android"
/** Search still finds Android's settings, now an entry above the categories rather than a Home row. */
internal val ANDROID_HIT=SettingHit(ANDROID,"Settings",ANDROID,"Android Settings")
/** MyGS Launcher: where the cards and the rail start inside the screen's safe margin, the shared content start. */
private val RAIL_START=Tv.ContentStart-BAR_SIDE_CUT-Tv.SafeX
private val HOME_WIDTH=560.dp
private val RAIL_WIDTH=176.dp
private val INFO_WIDTH=232.dp
private val GAP=24.dp
private val PANE_TOP=8.dp
private val RAIL_ICON_INSET=14.dp
/** MyGS Launcher's lists keep this far from the scroll area's edges, where they fade. */
private val EDGE=24.dp
/** The row each category (or extension page) was left on, for the next time it is entered. */
private val lastRow=mutableMapOf<String,String>()

enum class SettingsBack { PASS, CLOSE_EXTENSION, CLOSE_ADVANCED, TO_CARDS }
/** What B does here. Nothing once the tab was left: the screen stays composed while it slides away, and its hook with it. A group's Advanced page closes to its Advanced row. */
fun settingsBack(onSettings:Boolean,categoryOpen:Boolean,extensionOpen:Boolean,advancedOpen:Boolean=false)=when {
 !onSettings||!categoryOpen->SettingsBack.PASS
 extensionOpen->SettingsBack.CLOSE_EXTENSION
 advancedOpen->SettingsBack.CLOSE_ADVANCED
 else->SettingsBack.TO_CARDS
}
/** The opening focus may ask (again): Settings is still the page, nothing of it holds focus, no list is open and no direction key was pressed since it opened. */
fun opensFocus(onSettings:Boolean,held:String?,listOpen:Boolean,lastMoveAt:Long,opened:Long)=onSettings&&held==null&&!listOpen&&lastMoveAt<opened
/** The row the information column explains once [row] lost focus: still that row while its own list is open over it. */
fun infoAfterBlur(focusKey:String?,row:String,listOpen:Boolean)=if(focusKey==row&&!listOpen)null else focusKey
/** How far Up or Down on the About page scrolls it, in pixels: half the pane at most, and 0 at an end. */
fun aboutScrollBy(down:Boolean,at:Int,max:Int,viewport:Int)=if(down)minOf(viewport/2,max-at).coerceAtLeast(0) else -minOf(viewport/2,at).coerceAtLeast(0)
/** The row a category (or extension page) opens on: the one it was left on while it is still there, else its first; null when it has none and the anchor holds focus. */
fun entryRow(keys:List<String>,remembered:String?)=remembered?.takeIf{it in keys}?:keys.firstOrNull()

/**
 * Settings as on the desktop. It opens on the categories alone, as cards. A on one moves the
 * cards to the left as the rail and opens the category beside it: its rows in the middle, the
 * focused row's explanation on the right. In Launcher, Left from the rows reaches the rail.
 * LT and RT change the category in place and move focus to the new rows in both flavors. A group ends with an "Advanced" row that
 * opens its Advanced page in place of the rows; B returns to that row.
 * B returns from an extension's page to the extensions, then to the cards, then leaves. Rows stay one line; sentences live in the
 * information column only.
 */
@Composable
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
fun SettingsScreen(app:TvApp)=SettingMenuHost(Modifier.fillMaxSize().padding(top=18.dp,bottom=Tv.SafeY)){
 val nav=app.nav;val ui=app.ui
 val activity=androidx.compose.ui.platform.LocalContext.current as android.app.Activity
 val support=app.support
 val extensions=remember{ExtensionPane(app)}
 val described=remember{tvDescribed(app,activity)}
 /** The open category; null while only the cards show. */
 var cat by remember{mutableStateOf<Cat?>(null)}
 /** The category the panes draw: the open one, or the one being left while they fade. */
 var shown by remember{mutableStateOf(CATS.firstOrNull{it.id==nav.focus[SCREEN]}?:CATS.first())}
 // A served category reads its page when it shows and again when the online hosts, the language or this TV's
 // decoder facts (read off the main thread at start) change.
 val servingHosts by rememberOnline(app)
 val paired by remember(app){derivedStateOf{app.model.views.isNotEmpty()}}
 LaunchedEffect(shown,servingHosts,Strings.revision,support){if(shown.id in SERVED_PAGES)described.load(shown.id)}
 val launcher=BuildConfig.LAUNCHER
 /** The focused row; null while focus is on the categories or outside the screen. Read by the information column only, so a move between rows recomposes that alone. */
 val focusKey=remember{mutableStateOf<String?>(null)}
 /** The group whose Advanced page is open in place of the category's rows; null on the category itself. */
 var advanced by remember{mutableStateOf<String?>(null)}
 var refocus by remember{mutableStateOf(0)}
 /** A category was entered before it had rows (extensions still being read): enter when they arrive. */
 var pending by remember{mutableStateOf(false)}
 /** The category or row of this screen that holds focus now, if one does. */
 val held=remember{arrayOfNulls<String>(1)}
 fun railHeld()=launcher&&cat!=null&&CATS.any{it.id==held[0]}
 val menu=LocalSettingMenu.current
 val catFocus=remember{CATS.associateWith{FocusRequester()}}
 val rowFocus=remember{mutableMapOf<String,FocusRequester>()}
 /** Holds focus without a ring while rows are replaced, and on a page without rows (About, extensions being read). */
 val anchor=remember{FocusRequester()}
 /** The anchor was asked for on purpose; reached by a direction key instead, it hands focus on to the rows. */
 val parked=remember{booleanArrayOf(false)}
 fun park(){parked[0]=true;runCatching{anchor.requestFocus()}}
 val open=animateFloatAsState(if(cat!=null)1f else 0f,if(ui.reduced)snap() else Motion.drill(),label="settings")
 // About has nothing to focus: the anchor scrolls it and presses its update button, and it opens at the top.
 var anchored by remember{mutableStateOf(false)}
 val anchorPressed=remember{booleanArrayOf(false)}
 val aboutScroll=rememberScrollState();val page=rememberCoroutineScope()
 LaunchedEffect(shown,cat!=null){if(cat!=null)aboutScroll.scrollTo(0)}
 val panes by remember{derivedStateOf{open.value>0f}}

 /** This TV's own rows, each group ending with its Advanced row, or the open Advanced page alone. */
 /** MyGS Launcher: the rows where the key towards the rail (Left, in Arabic Right) has nothing left to change, so it goes on to the rail. Filled as the page is built. */
 val leftFree=HashSet<String>()
 // The keys towards the rail and back to its rows: the rail is at the right in Arabic.
 val rtl=LocalLayoutDirection.current==LayoutDirection.Rtl
 val toRail=if(rtl)Key.DirectionRight else Key.DirectionLeft
 val toRows=if(rtl)Key.DirectionLeft else Key.DirectionRight
 fun own(rows:List<RowGroup>)=withAdvanced(rows,advanced){g->advanced=g;park();refocus++}
  .onEach{g->g.rows.forEach{if(it.leftAtStart())leftFree+=it.key}}.map{it.tv()}
 // Hidden apps' names, from the installed apps Home keeps; a package name for one that is not among them.
 val installed=app.homeLists?.apps
 val appNames=remember(installed){installed.orEmpty().associate{it.pkg to it.label}}

 // Turn off after asks to be a device admin: saved only once granted.
 val pendingOff=remember{arrayOfNulls<String>(1)}
 val askAdmin=androidx.activity.compose.rememberLauncherForActivityResult(androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult()){
  pendingOff[0]?.let{v->if(Standby.active(activity))ui.settings.launcher.changeTurnOffAfter(v)};pendingOff[0]=null
  Standby.asking=false
 }
 // Settings gone, an answer reaches nobody and its choice is lost.
 if(launcher)DisposableEffect(Unit){Standby.giveBackUnused(activity,ui.settings.launcher.turnOffAfter);onDispose{Standby.asking=false}}
 val groups=when(shown){
  Cat.HOME->own(homePage(app,activity,appNames){v->
   pendingOff[0]=v;Standby.asking=true;runCatching{askAdmin.launch(Standby.ask(activity))}.onFailure{pendingOff[0]=null;Standby.asking=false}
  })
  Cat.APP->own(appPage(app,described){PlayingDisplayProbe.copyDeviceReport(activity);app.ui.cue(Cue.CONFIRM)})
  Cat.PICTURE->own(servedPage(app,described,"picture"))
  Cat.STREAMING->own(servedPage(app,described,"streaming"))
  // The anchor holds focus while the rows are replaced, so it is never left on a row that is gone.
  // Only while focus is still on this screen: the answer never pulls it out of the tab bar.
  Cat.EXTENSIONS->extensionsPage(app,extensions){if(held[0]!=null&&!railHeld()){park();refocus++}}
  Cat.ABOUT->emptyList()
 }
 val items=groups.flatMap{it.items}
 val pane=extensions.open?.takeIf{shown==Cat.EXTENSIONS}?.let{"extensions/${it.target.hostId}/${it.extension.id}"}?:advanced?.let{"${shown.id}/advanced/$it"}?:shown.id
 val current by rememberUpdatedState(pane to items)
 /** Focus to where it belongs now: the open category's row, the anchor when it has none, or the card while only the cards show. */
 val enter=remember{{
  val (p,list)=current
  val target=rowFocus[entryRow(list.map{it.key},lastRow[p])]
  pending=cat!=null&&target==null
  if(cat==null)runCatching{catFocus.getValue(shown).requestFocus()} else if(target!=null)runCatching{target.requestFocus()} else park()
  Unit
 }}
 /** Opens [c]: focus waits on the anchor (no ring) until its rows are drawn, never on the rail. */
 fun choose(c:Cat){advanced=null;shown=c;cat=c;nav.focus[SCREEN]=c.id;park();refocus++}
 // The system search chose a row: its category opens on it.
 LaunchedEffect(nav.settingsTarget){
  val (catId,row)=nav.settingsTarget?:return@LaunchedEffect
  nav.settingsTarget=null
  if(catId==ANDROID){runCatching{activity.startActivity(android.content.Intent(android.provider.Settings.ACTION_SETTINGS))};return@LaunchedEffect}
  CATS.firstOrNull{it.id==catId}?.let{c->lastRow[c.id]=row;choose(c)}
 }
 /** LT and RT: the previous or next category, opened in place; at an end nothing changes. */
 fun page(d:Int){
  val from=if(cat!=null)shown else CATS.firstOrNull{it.id==nav.focus[SCREEN]}?:shown
  val next=stepIndex(CATS.size,CATS.indexOf(from),d)?.let{CATS[it]}
  if(next==null){ui.cue(Cue.ERROR);return}
  ui.cue(Cue.PAGE)
  pending=false;if(shown==Cat.EXTENSIONS)extensions.close()
  choose(next)
 }
 // One Back hook for this visit: out of an extension's page, then back to the cards.
 val hook=remember{{
  when(settingsBack(nav.top==Route.Home(Tab.SETTINGS),cat!=null,shown==Cat.EXTENSIONS&&extensions.open!=null,advanced!=null)){
   SettingsBack.PASS->false
   SettingsBack.CLOSE_EXTENSION->{park();extensions.close();refocus++;true}
   // Back to the row that opened the page.
   SettingsBack.CLOSE_ADVANCED->{park();advanced?.let{lastRow[shown.id]=advancedKey(it)};advanced=null;refocus++;true}
   // An extension's page that was asked for and has not answered is not opened behind the cards.
   // The card takes focus once cat is null (beside an open category the rail is not focusable), and again after the next frames if it could not yet.
   SettingsBack.TO_CARDS->{pending=false;extensions.close();advanced=null;cat=null;runCatching{catFocus.getValue(shown).requestFocus()};refocus++;true}
  }
 }}
 DisposableEffect(Unit){nav.onBack=hook;onDispose{extensions.close();if(nav.onBack===hook)nav.onBack=null}}
 // A category or an extension's page opened or closed: focus goes to its rows once they are drawn.
 LaunchedEffect(refocus){if(refocus>0){withFrameNanos{};withFrameNanos{};enter()}}
 LaunchedEffect(pane,items.isNotEmpty()){if(pending&&items.isNotEmpty()){withFrameNanos{};withFrameNanos{};if(pending&&!railHeld())enter()}}
 // Opening Settings puts focus on the category it was left on, unless the user is moving along the tab bar.
 LaunchedEffect(nav.windowFocus){
  withFrameNanos{}
  // Moving along the tab bar keeps focus there; a gear or tab chosen with A moved nothing just now (MyGS Launcher).
  if(nav.inTabs&&ui.lastMoveAt>0&&(!launcher||android.os.SystemClock.uptimeMillis()-ui.lastMoveAt<TAB_MOVE_MS))return@LaunchedEffect
  // The first frames can come before the window has focus, and the screen being left asks for focus
  // while it slides away: ask for the whole window, as that screen does, not only until the first time it lands.
  val opened=android.os.SystemClock.uptimeMillis()
  repeat(20){if(opensFocus(nav.top==Route.Home(Tab.SETTINGS),held[0],menu?.open!=null,ui.lastMoveAt,opened))enter();delay(50)}
 }
 val online=servingHosts
 // The anchor takes focus before a reload drops the focused row (its host went offline), then the rows that are left do.
 LaunchedEffect(cat==Cat.EXTENSIONS,online){if(cat==Cat.EXTENSIONS)extensions.load(online){got->
  if(extensions.open==null&&extensionRowGone(held[0],got)){park();refocus++}
 }}

 // A slide comes from the side the language reads towards.
 val side=if(androidx.compose.ui.platform.LocalLayoutDirection.current==androidx.compose.ui.unit.LayoutDirection.Rtl)-1f else 1f
 Box(Modifier.fillMaxSize().onPreviewKeyEvent{e->
  // LT and RT step through the categories from anywhere in Settings (docs/design.md); LB and RB stay the tabs'.
  if(e.key!=Key.ButtonL2&&e.key!=Key.ButtonR2||nav.top!=Route.Home(Tab.SETTINGS))false
  else {if(e.type==KeyEventType.KeyDown&&e.nativeKeyEvent.repeatCount==0)page(if(e.key==Key.ButtonR2)1 else -1);true}
 }){
  // One list for the cards and the rail. Its width and place follow the opening in the layout
  // pass only: nothing recomposes while it moves.
  // The cards sit centred and slide to the rail's place as a category opens (MyGS Launcher: to the content start).
  // Down from the top bar lands on the remembered category (Home by default), never on Android Settings above it.
  Column(Modifier.focusProperties{onEnter={if(cat==null&&requestedFocusDirection==androidx.compose.ui.focus.FocusDirection.Down)runCatching{catFocus.getValue(shown).requestFocus()}}}.focusGroup().layout{m,c->
   val t=open.value;val home=HOME_WIDTH.roundToPx().coerceAtMost(c.maxWidth);val w=lerp(home,RAIL_WIDTH.roundToPx(),t)
   val p=m.measure(Constraints(w,w,0,c.maxHeight))
   // The folded Android Settings entry still leaves its gap: lift the rail by it so it lines up with the rows.
   layout(c.maxWidth,p.height){p.placeRelative(lerp((c.maxWidth-home)/2,if(launcher)RAIL_START.roundToPx() else 0,t),if(launcher)-(PANE_TOP.toPx()*t).roundToInt() else 0)}
  }.padding(top=PANE_TOP),verticalArrangement=Arrangement.spacedBy(PANE_TOP)){
   // MyGS Launcher: Android's own settings sit above Home, reached with Up; focus still starts on Home.
   // Not a category: it fades and folds away as one opens, so the rail lines up with the rows.
   if(launcher)Box(Modifier.layout{m,c->
    val p=m.measure(c);val t=open.value
    layout(p.width,(p.height*(1f-t)).roundToInt()){p.placeRelativeWithLayer(0,0){alpha=1f-t}}
   }){
    LauncherRailItem(R.drawable.ic_settings,"Android Settings",home=true,selected=false,open=open,
     modifier=Modifier.focusProperties{canFocus=cat==null}
      .onFocusChanged{if(it.isFocused){held[0]=ANDROID;focusKey.value=null;nav.inTabs=false} else if(held[0]==ANDROID)held[0]=null}
      .onKeyEvent{e->e.key==Key.DirectionRight||e.key==Key.DirectionLeft}){
     runCatching{activity.startActivity(android.content.Intent(android.provider.Settings.ACTION_SETTINGS))}
    }
   }
   Box{
    Column(verticalArrangement=Arrangement.spacedBy(8.dp)){
     CATS.forEachIndexed{i,c->
      val m=Modifier.focusRequester(catFocus.getValue(c))
       // MyGS Launcher: beside an open category the rail takes focus too (Left from the rows); focusing an entry shows it.
       .focusProperties{
        canFocus=cat==null||launcher
        if(launcher&&cat!=null){
         CATS.getOrNull(i-1)?.let{up=catFocus.getValue(it)}
         down=CATS.getOrNull(i+1)?.let{catFocus.getValue(it)}?:FocusRequester.Cancel
        }
       }
       .onFocusChanged{
        if(!it.isFocused){if(held[0]==c.id)held[0]=null;return@onFocusChanged}
        held[0]=c.id;focusKey.value=null;nav.focus[SCREEN]=c.id;nav.inTabs=false;nav.lastFocused=catFocus.getValue(c)
        if(cat!=null){
         pending=false
         if(shown!=c){if(shown==Cat.EXTENSIONS)extensions.close();advanced=null;shown=c;cat=c}
        }
       }
       // Nothing is reached sideways or below the cards; beside an open category Right goes back to its rows.
       .onKeyEvent{e->
        if(e.key==toRows&&cat!=null&&launcher){if(e.type==KeyEventType.KeyDown)enter();true}
        else e.key==Key.DirectionRight||e.key==Key.DirectionLeft||(e.key==Key.DirectionDown&&cat==null&&c==CATS.last())
       }
      if(launcher)LauncherRailItem(c.icon,c.label,home=cat==null,selected=cat!=null&&shown==c,open=open,modifier=m){choose(c)}
      else RailItem(c.icon,c.label,c.summary,home=cat==null,selected=cat!=null&&shown==c,open=open,modifier=m){choose(c)}
     }
    }
    val index=CATS.indexOf(shown)
    PadHint(PadKey.L2,ui,Modifier.align(Alignment.TopStart).padding(start=RAIL_ICON_INSET).offset(y=-EDGE),show=cat!=null&&stepIndex(CATS.size,index,-1)!=null)
    PadHint(PadKey.R2,ui,Modifier.align(Alignment.BottomStart).padding(start=RAIL_ICON_INSET).hang(),show=cat!=null&&stepIndex(CATS.size,index,1)!=null)
   }
  }
  if(panes||cat!=null)Row(Modifier.fillMaxSize().padding(start=RAIL_WIDTH+GAP+if(launcher)RAIL_START else 0.dp,end=if(launcher)RAIL_START else 0.dp).graphicsLayer{alpha=open.value;translationX=side*(1f-open.value)*32.dp.toPx()},horizontalArrangement=Arrangement.spacedBy(GAP)){
   // About fills the width: it has no information column, as on the desktop.
   if(shown==Cat.ABOUT)AboutPage(app,support,aboutScroll,Modifier.weight(1f).fillMaxHeight(),anchored)
   else {
    key(pane){
     val scroll=rememberScrollState();val scope=rememberCoroutineScope()
     // Padding inside the scroll area keeps the focused row's ring from being clipped. MyGS Launcher: the list fades at
     // its top and bottom edges and keeps the focused row clear of the fade.
     CompositionLocalProvider(androidx.compose.foundation.gestures.LocalBringIntoViewSpec provides if(launcher)edgeSpec else androidx.compose.foundation.gestures.LocalBringIntoViewSpec.current){
     Column(Modifier.weight(1f).fillMaxHeight().then(if(launcher)Modifier.edgeFade(fadeTop={scroll.value>0}) else Modifier).verticalScroll(scroll)
      .padding(start=if(launcher)0.dp else PANE_TOP,end=if(launcher)0.dp else PANE_TOP,top=PANE_TOP,bottom=if(launcher)EDGE else PANE_TOP),verticalArrangement=Arrangement.spacedBy(8.dp)){
      if(items.isEmpty())Txt(extensionsQuiet(paired,extensions,online),Tv.Caption,
       if(launcher)Modifier else Modifier.padding(top=14.dp,start=8.dp))
      groups.forEachIndexed{g,group->
       // The first heading stays short, so the first row sits near the top; Up from it finds the tab bar.
       key(group.id){
        val heading=group.heading
        if(heading==null)SettingSection(group.title,group.icon,if(g==0)Modifier else Modifier.padding(top=14.dp),if(group.logo)null else Tv.Muted)
        else Box(if(g==0)Modifier else Modifier.padding(top=14.dp)){heading()}
       }
       group.items.forEach{item->
        key(item.key){
         item.row(Modifier.focusRequester(rowFocus.getOrPut(item.key){FocusRequester()})
          .onFocusChanged{
           if(it.hasFocus){
            held[0]=item.key;focusKey.value=item.key;lastRow[pane]=item.key;pending=false;nav.inTabs=false;nav.lastFocused=rowFocus[item.key]
            // The first row brings its section's heading back with it.
            if(item===items.first())scope.launch{scroll.animateScrollTo(0)}
           // Its explanation stays while its own list is open over it.
           } else {if(held[0]==item.key)held[0]=null;focusKey.value=infoAfterBlur(focusKey.value,item.key,menu?.open!=null)}
          }
          // MyGS Launcher: a control on its first value, an off switch or a slider at its minimum passes Left on to the rail.
          .onPreviewKeyEvent{
           if(!launcher||it.key!=toRail||item.key !in leftFree)false
           else {if(it.type==KeyEventType.KeyDown)runCatching{catFocus.getValue(shown).requestFocus()};true}
          }
          // Left does nothing on a row that does not use it (a control takes Left itself): the rail is never reached.
          // Down stops at the last row: the anchor lies below it.
          .onKeyEvent{
           when {
            // MyGS Launcher: Left reaches the open category on the rail.
            it.key==toRail->{if(launcher&&it.type==KeyEventType.KeyDown)runCatching{catFocus.getValue(shown).requestFocus()};true}
            it.key==Key.DirectionDown->item===items.last()&&extensions.open==null
            else->false
           }
          })
        }
       }
      }
     }
    }
    }
    FocusedInfo(focusKey,items,SettingInfo(if(shown==Cat.EXTENSIONS)extensions.open?.extension?.name?:"Your add-ons" else shown.label,shown.about),extensions.note.takeIf{shown==Cat.EXTENSIONS},Modifier.width(INFO_WIDTH).fillMaxHeight())
   }
  }
  // The anchor: invisible, under the rail at the bottom, outside every row's Up and Down. On About Up and Down scroll the page.
  Box(Modifier.align(Alignment.BottomStart).size(1.dp).focusRequester(anchor)
   .focusProperties{canFocus=cat!=null}
   .onFocusChanged{
    anchored=it.isFocused;anchorPressed[0]=false
    if(!it.isFocused){parked[0]=false;if(held[0]==ANCHOR)held[0]=null;return@onFocusChanged}
    held[0]=ANCHOR;focusKey.value=null;nav.inTabs=false;nav.lastFocused=anchor
    if(!parked[0])refocus++
   }
   // It keeps every direction: B, LT and RT leave it, as they leave a row.
   .onKeyEvent{e->
    if(shown==Cat.ABOUT&&confirmKey(e.key)){
     // The release of a press that began here: the one that opened About does not count.
     if(e.type==KeyEventType.KeyDown){if(e.nativeKeyEvent.repeatCount==0)anchorPressed[0]=true}
     else if(anchorPressed[0]){anchorPressed[0]=false;app.updates?.button()?.act?.let{ui.cue(Cue.CONFIRM);it()}}
     return@onKeyEvent true
    }
    val down=e.key==Key.DirectionDown
    if(!down&&e.key!=Key.DirectionUp){
     if(launcher&&e.key==toRail&&e.type==KeyEventType.KeyDown)runCatching{catFocus.getValue(shown).requestFocus()}
     return@onKeyEvent e.key==Key.DirectionLeft||e.key==Key.DirectionRight
    }
    val by=if(shown==Cat.ABOUT)aboutScrollBy(down,aboutScroll.value,aboutScroll.maxValue,aboutScroll.viewportSize) else 0
    if(by!=0&&e.type==KeyEventType.KeyDown)page.launch{aboutScroll.animateScrollBy(by.toFloat(),if(ui.reduced)snap() else Motion.peer())}
    true
   }.focusable())
 }
}

/** The information column for the focused row of [items], else [fallback]: the only reader of [focusKey]. */
@Composable
private fun FocusedInfo(focusKey:State<String?>,items:List<SettingItem>,fallback:SettingInfo,note:String?,modifier:Modifier)=
 InfoPane(items.firstOrNull{it.key==focusKey.value}?.info?:fallback,note,modifier)

/** MyGS Launcher's scroll areas keep a focused row [EDGE] clear of their edges (where [edgeFade] fades them). */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
private val edgeSpec=object:androidx.compose.foundation.gestures.BringIntoViewSpec{
 override fun calculateScrollDistance(offset:Float,size:Float,containerSize:Float):Float{
  val m=containerSize*0.06f
  return edgeScroll(offset,size,containerSize,m)
 }
}
/** How far to scroll so an item at [offset] of [size] sits [margin] inside a [container]: 0 when it already does. */
fun edgeScroll(offset:Float,size:Float,container:Float,margin:Float):Float{
 val m=margin.coerceAtMost(((container-size)/2).coerceAtLeast(0f))
 return when{offset<m->offset-m;offset+size>container-m->offset+size-(container-m);else->0f}
}
/** Fades content into nothing over [edge] at the top and bottom: one offscreen layer, no per-frame allocation. */
internal fun Modifier.edgeFade(edge:androidx.compose.ui.unit.Dp=EDGE,fadeTop:()->Boolean={true})=graphicsLayer{compositingStrategy=androidx.compose.ui.graphics.CompositingStrategy.Offscreen}.drawWithCache{
 val f=(edge.toPx()/size.height).coerceIn(0f,0.5f)
 val brush=androidx.compose.ui.graphics.Brush.verticalGradient(0f to androidx.compose.ui.graphics.Color.Transparent,f to androidx.compose.ui.graphics.Color.Black,1f-f to androidx.compose.ui.graphics.Color.Black,1f to androidx.compose.ui.graphics.Color.Transparent)
 val bottom=androidx.compose.ui.graphics.Brush.verticalGradient((1f-f) to androidx.compose.ui.graphics.Color.Black,1f to androidx.compose.ui.graphics.Color.Transparent)
 onDrawWithContent{drawContent();drawRect(if(fadeTop())brush else bottom,blendMode=androidx.compose.ui.graphics.BlendMode.DstIn)}
}

/**
 * MyGS Launcher's category entry: one line, icon and name, flat. A card on the surface while only the cards show; on the
 * rail the open category is marked by a short accent bar, an accent icon and a faint fill, never a tint: the focused
 * row's tint stays the only blue fill, so "selected" never reads as "focused".
 */
@Composable
private fun LauncherRailItem(icon:Int,label:String,home:Boolean,selected:Boolean,open:State<Float>,modifier:Modifier,onClick:()->Unit){
 val ink=if(home||selected)Tv.Foreground else Tv.Muted
 Row(modifier.fillMaxWidth().height(TvControls.railItem).tvFocus(onClick,radius=Tv.ControlRadius,grow=TvControls.rowGrow,kind=FocusLook.ROW)
  .drawBehind{
   val t=open.value;val r=androidx.compose.ui.geometry.CornerRadius(Tv.ControlRadius.toPx())
   if(t<1f)drawRoundRect(Tv.Surface,alpha=1f-t,cornerRadius=r)
   if(selected){
    drawRoundRect(Tv.Raised,alpha=0.45f*t,cornerRadius=r)
    val bh=20.dp.toPx();val bw=3.dp.toPx()
    val x=if(layoutDirection==LayoutDirection.Rtl)size.width-4.dp.toPx()-bw else 4.dp.toPx()
    drawRoundRect(Tv.Accent,androidx.compose.ui.geometry.Offset(x,(size.height-bh)/2),androidx.compose.ui.geometry.Size(bw,bh),androidx.compose.ui.geometry.CornerRadius(bw/2),alpha=t)
   }
  }.padding(horizontal=RAIL_ICON_INSET),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
  SettingIcon(icon,20.dp,if(selected)Tv.Accent else ink)
  Txt(label,Tv.ScreenTitle.copy(color=ink))
 }
}
