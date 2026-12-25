package app.mygs.phone.game

import android.app.Activity
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import app.mygs.core.library.*
import app.mygs.core.panel.*
import app.mygs.phone.EntryFocus
import app.mygs.phone.PanelSheet
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.StripTab
import app.mygs.phone.sheetScroll
import app.mygs.phone.play.pageRows
import app.mygs.core.settings.RowSpec
import app.mygs.core.settings.SettingInfo
import app.mygs.core.settings.advancedKey
import app.mygs.phone.tryFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.Cue
import app.mygs.ui.GamePageSection
import app.mygs.ui.LinkRow
import app.mygs.ui.PageConfirmDialog
import app.mygs.ui.LocalPageAssets
import app.mygs.ui.PageTab
import app.mygs.ui.PlayingDisplayProbe
import app.mygs.ui.SettingSection
import app.mygs.ui.SpecControl
import app.mygs.ui.icon
import app.mygs.ui.pageTabs
import app.mygs.ui.rememberPageAssets
import app.mygs.ui.Spinner

/** The game panel's data over this phone's model, with the error cue. */
fun gamePanelData(app: PhoneApp) =
    GamePanelData(app.model::pageFeature, app.model::submit, app.post, { app.cue(Cue.ERROR) }, app.model::refresh)

/** The row that opens a tab's Advanced rows. */
val GAME_ADVANCED=advancedKey("game")

data class MoreTab(val id: String, val label: String, val icon: Int, val page: PageTab?, val play: PlayTab?)

/** About sits on the game page. The overlay's tabs with a row the game keeps of its own ([gameSettingsTabs]) follow the page's other tabs. */
fun moreTabs(page: Page?, play: List<PlayTab>): List<MoreTab> =
    pageTabs(page).filter { it.id != "about" }.map { t -> MoreTab(t.id, t.label, t.icon, t, null) } +
        play.map { MoreTab(it.name.lowercase(), it.label, it.icon(), null, it) }

/**
 * More opens as a right-side sheet with a rail of icon tabs and the active tab's rows beside it. The overlay's tabs
 * edit this game's own values over Settings' defaults with the overlay's own rows ([gameSettingsRows]), each tagged
 * Changed for this game (with Reset) or Default, then Use defaults. The rail takes taps only; LB/RB
 * and LT/RT switch tabs, round past the ends. It opens on the first tab with focus on its first row (keyboard
 * mode); Up on the first row and Down on the last scroll the rest into view. B closes an open choice list, then the sheet ([app.mygs.phone.PhoneNav.menuClose],
 * [app.mygs.phone.PhoneNav.gameSheet]).
 */
@Composable
fun GamePanelSheet(
 app: PhoneApp, title: Title, game: Game, target: PageTarget, page: Page?,
 data: GamePanelData, launch: (String) -> Unit,
){
 val nav=app.nav
 val activity=LocalContext.current as Activity
 val sup=remember{PlayingDisplayProbe.support(activity,phone=true)}
 val hz=remember{PlayingDisplayProbe.refreshRates(activity)}
 // This game's values, read again after a reset or once its host's values arrive.
 var values by remember(title.key,game.hostId,game.id,app.hostValues.version){mutableStateOf(app.valuesFor(title,game))}
 fun rebuilt(){val playing=values===app.playSettings;values=app.games.forGame(title,game);if(playing)app.playSettings=values}
 // The overlay's rows, built while the game is not playing.
 val c=PlayContext(app.player,app.settings,sup,values,phone=true,hz=hz,page=page,microphone={if(it)app.askMicrophone()},pad=app.hostValues.padChoice(game),layout=app.hostValues.layoutChoice(game))
 val tabs=moreTabs(page,gameSettingsTabs(c))
 var tab by remember { mutableStateOf<String?>(null) }
 val active = tabs.firstOrNull { it.id == tab } ?: tabs.first()
 val lock = if (!app.model.online(game.hostId)) "${app.model.host(game.hostId)?.name?:"The host"} is offline" else null
 val sections = active.page?.sections.orEmpty()
 val menuHere = if (active.id == tabs.first().id) {
  gamePageParts(page).menu
 } else emptyList()
 val rows=remember{FocusRequester()}
 val scroll=rememberScrollState()
 /** The tab switched while focus was in its rows: the rows leaving drop it, so it goes to the new tab's first row even in touch mode. */
 var stepped by remember{mutableStateOf(false)}
 val held=remember{booleanArrayOf(false)}
 /** A tab's Advanced rows are shown in place of its rows; [returned] after Back left them, so focus goes to their row. */
 var advanced by remember{mutableStateOf(false)}
 var returned by remember{mutableStateOf(false)}
 val advancedRow=remember{FocusRequester()}
 fun show(t: MoreTab) {
  if (t.id == active.id) return
  app.cue(Cue.PAGE)
  stepped = held[0]
  tab = t.id
  advanced = false; returned = false
 }
 // Back leaves the Advanced rows for their row before it closes the sheet (the hook Settings uses for its own).
 DisposableEffect(Unit){
  val hook={if(advanced){advanced=false;returned=true;true}else false}
  nav.settingsBack=hook;onDispose{if(nav.settingsBack===hook)nav.settingsBack=null}
 }
 // Start at the top when the tab changes or its page arrives.
 LaunchedEffect(active.id, page != null) { scroll.scrollTo(0) }
 EntryFocus(sheet = true, key = active.id to advanced, always = stepped || advanced || returned, late = page != null) {
  if (returned) advancedRow.tryFocus() else rows.tryFocus()
 }
 PanelSheet({nav.gameSheet=null},380.dp,title.name,name=true,tabs=tabs.map{t->StripTab(t.id,t.icon,t.label,t.id==active.id){show(t)}}){
  Column(Modifier.fillMaxSize().onKeyEvent{e->
   val d=when(e.key){Key.ButtonL1,Key.ButtonL2->-1;Key.ButtonR1,Key.ButtonR2->1;else->return@onKeyEvent false}
   if(e.type==KeyEventType.KeyDown&&e.nativeKeyEvent.repeatCount==0)show(stepTab(tabs,active,d))
   true
  }.focusRequester(rows).onFocusChanged{held[0]=it.hasFocus;if(it.hasFocus)stepped=false}.focusGroup().sheetScroll(scroll).padding(12.dp),verticalArrangement=Arrangement.spacedBy(4.dp)){
   data.note?.let{BasicText(it,style=Phone.Caption.copy(color=MygsColors.Warn),modifier=Modifier.padding(start=4.dp),maxLines=2)}
   val play=active.play
   if(play!=null){
     ThisGameHeading()
     val all=gameSettingsRows(play,c)
     if(advanced)SettingSection("Advanced")
     pageRows(all,advanced).forEach{r->key(r.key){
      SpecControl(r.spec)
      r.note?.let{BasicText(it,style=Phone.Hint,modifier=Modifier.padding(start=12.dp),maxLines=2)}
      if(r.key==PAD_ROW)GameRowTag(app.hostValues.controllerTypeChanged(game)){app.hostValues.changeControllerType(game,null)}
      else if(r.key==LAYOUT_ROW)GameRowTag(app.hostValues.layoutChanged(game)){app.hostValues.changeLayout(game,null)}
      else GameRowTag(app.games.custom(title,r.key)){app.hostValues.reset(title,game,r.key);rebuilt()}
     }}
     if(!advanced&&all.any{it.advanced})SpecControl(RowSpec.Link(GAME_ADVANCED,SettingInfo("Advanced",""),"",open={advanced=true;returned=false}),Modifier.focusRequester(advancedRow))
     UseDefaultsRow(app.games.custom(title)){app.hostValues.reset(title,game);rebuilt()}
   }else{
    if (active.id == "maintenance") MaintenanceTab(app, title, game, target, data)
    if (page != null) {
     val assets = rememberPageAssets(
      app.art, game.hostId, page, sections + menuHere, app.model.jobs(game.hostId), app.post,
     )
     CompositionLocalProvider(LocalPageAssets provides assets) {
      sections.forEach { section ->
       key(section.id) { GamePageSection(section, page, target, data, lock, game.running, launch) }
      }
      if (menuHere.isNotEmpty()) Heading("Actions")
      menuHere.forEach { section ->
       key(section.id) { GamePageSection(section, page, target, data, lock, game.running, launch) }
      }
     }
    }
    if (active.id == "advanced") Identifiers(app, game, first = sections.isEmpty())
    if (lock == null && !game.running) {
     val resets = resetItems(sections)
     if (resets.isNotEmpty()) LinkRow("Reset", "") {
      resets.forEach { (section, item) -> data.edit(target, section, item, null) }
     }
    }
   }
  }
 }
}

/** A group's heading in a tab (desktop UI-Group); the first sits at the top. */
@Composable
private fun Heading(text:String,first:Boolean=false)=SettingSection(text,modifier=if(first)Modifier else Modifier.padding(top=8.dp))

/** The installation's job on its host, Uninstall when the copy can go, then Hide or Show (every game has it). */
@Composable
private fun MaintenanceTab(app:PhoneApp,title:Title,game:Game,target:PageTarget,data:GamePanelData){
 val model=app.model
 val listed=jobFor(game,model.jobs(game.hostId))
 // Uninstalling shows at once after the confirmation and while the host's job runs, in place of Uninstall.
 val removing=uninstalling(game,listed,model.uninstallAsked(game))
 val job=listed?.takeIf{it.id.isNotEmpty()&&model.online(game.hostId)&&it.kind!="uninstall"}
 val actions=job?.let(::coverJobActions)?.takeIf{it.toggle!=null||it.cancel}
 if(job!=null&&actions!=null){
  Heading(job.extension?.let { job.displayTitle } ?: if(job.kind=="uninstall")"Uninstall" else "Download",first=true)
  val status=coverStatus(job).let{s->listOfNotNull(s.label,s.percent?.takeUnless{s.busy}?.let{"$it%"}).joinToString(" ")}
  actions.toggle?.let{LinkRow(it,status){data.job(target,if(it=="Pause")"pause" else "resume",job)}}
  // Cancel asks first, about this job only: one that ended or was replaced takes its question with it.
  var cancelling by remember(game.hostId,job.id){mutableStateOf(false)}
  if(actions.cancel)LinkRow("Cancel",if(actions.toggle==null)status else ""){cancelling=true}
  if(cancelling&&actions.cancel){
   val words=cancelWords(job)
   PageConfirmDialog("Cancel ${title.name}?",words.cancel,danger=false,dismiss={cancelling=false},dismissLabel=words.keep){cancelling=false;data.job(target,"cancel",job)}
  }
 }
 // Uninstall asks first; focus starts on Cancel.
 var asking by remember(game.hostId,game.id){mutableStateOf(false)}
 val removable=!removing&&canUninstall(game,listed,model.online(game.hostId))
 if(removable||removing)Heading("Installation",first=actions==null)
 if(removing)LinkRow("Uninstalling","",leading={Spinner(16.dp,MygsColors.Muted)})
 else if(removable)LinkRow("Uninstall","",ink=MygsColors.Danger){asking=true}
 // A dialog hidden because the copy stopped qualifying must not come back by itself.
 LaunchedEffect(removable){if(!removable)asking=false}
 val host=model.host(game.hostId)?.name?:"the host"
 if(asking&&removable)PageConfirmDialog("Uninstall ${title.name} from $host?","Uninstall",danger=true,dismiss={asking=false},detail=listOf("Setup changes are lost. Mods and other files you added stay.")){
  asking=false
  // A second send is refused: the row turns into Uninstalling until the job ends or the host says no.
  model.askUninstall(game)
  // The host may ask about the saves it cannot simply remove: read now, its window opens over this panel.
  data.uninstall(target,game){ok->if(ok)app.asks.askAbout(game.hostId,game.id) else model.uninstallAskEnded(game)}
 }
 Heading("Library",first=actions==null&&!removable&&!removing)
 // Hide and Show act on the whole title (every copy), as on the TV and the desktop.
 LinkRow(if(title.hidden)"Show" else "Hide",""){
  model.mark(title,hidden=!title.hidden){who->data.note="$who could not save it";app.cue(Cue.ERROR)}
 }
}

@Composable
private fun Identifiers(app:PhoneApp,game:Game,first:Boolean){
 Heading("Identifiers",first=first)
 LinkRow("Game id",game.id)
 if(game.sourceId.isNotEmpty())LinkRow("Store id",game.sourceId)
 LinkRow("Host",app.model.host(game.hostId)?.name?:"Host")
}
