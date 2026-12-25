package app.mygs.receiver.tv

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.layout
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.zIndex
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.mygs.ui.R
import app.mygs.core.art.*
import app.mygs.core.library.*
import app.mygs.core.panel.*
import app.mygs.core.settings.RowSpec
import app.mygs.core.settings.SettingInfo
import app.mygs.ui.*
import kotlinx.coroutines.launch

/** Narrower than the first build, with tighter rows. */
private val PANEL_WIDTH=440.dp
private val TAB=44.dp
private val RAIL_PAD=8.dp

/**
 * The game panel (desktop ui/GamePanel.svelte): a floating sheet with a rail of icon tabs and the
 * open tab's rows beside it; no game name, the page behind shows it.
 * As on the desktop (VerticalTabs.svelte), a tab is its icon only and its name floats beside it
 * while it is focused. The rail never takes focus: LB/RB and LT/RT are the only way between tabs,
 * the arrows move among the open tab's rows, and B closes the panel.
 * It opens on the first tab, focus on its first row. After the host page's tabs come the overlay's tabs with a row
 * the game keeps of its own: the overlay's own rows ([gameSettingsRows]), each tagged Changed for this game (with
 * Reset) or Default, then Use defaults; a tab with advanced rows ends with Advanced, and B returns to that row.
 */
@Composable
fun GamePanel(
 app:TvApp,open:Boolean,title:Title,game:Game,target:PageTarget,page:Page?,
 data:GamePanelData,launch:(String)->Unit,onClose:()->Unit,
){
 val ui=app.ui
 // This game's values, read again after a reset or once its host's values arrive.
 var values by remember(title.key,game.hostId,game.id,app.hostValues.version){mutableStateOf(app.valuesFor(title,game))}
 fun rebuilt(){val playing=values===app.playSettings;values=app.games.forGame(title,game);if(playing)app.playSettings=values}
 // The overlay's rows, built while the game is not playing.
 val c=PlayContext(app.player,ui.settings,app.support,values,page=page,microphone={if(it)app.askMicrophone()},pad=app.hostValues.padChoice(game),layout=app.hostValues.layoutChoice(game))
 val play=gameSettingsTabs(c)
 val tabs=pageTabs(page)+play.map{PageTab(playTabId(it),it.label,it.icon(),emptyList())}
 val active=activePageTab(tabs,data.tab)
 val playing=play.firstOrNull{playTabId(it)==active.id}
 /** The open tab's Advanced rows are shown in place of its rows; [returned] after B left them, so focus goes to their row. */
 var advanced by remember{mutableStateOf(false)}
 var returned by remember{mutableStateOf(false)}
 val advancedRow=remember{FocusRequester()}
 val menu=page?.sectionsFor("menu").orEmpty().filter{section->section.items.any{it.kind=="button"}}
 val menuHere=menu.takeIf{active.id==tabs.first().id}.orEmpty()
 val jobs=app.model.jobs(game.hostId)
 val online=app.model.online(game.hostId)
 val lock=if(!online)"${app.model.host(game.hostId)?.name?:"The host"} is offline" else null
 LaunchedEffect(open,active.id){if(open)data.tab=active.id}
 val rows=remember{FocusRequester()}
 /** Raised by LB/RB: once the new tab's rows are drawn, focus goes into them (or stays on the anchor when it has none). */
 var stepped by remember{mutableStateOf(0)}
 /** Holds focus without a ring while a tab's rows are replaced; focusable only then, so no arrow key finds it. */
 val anchor=remember{FocusRequester()}
 var parked by remember{mutableStateOf(false)}
 val anchorHeld=remember{booleanArrayOf(false)}
 // Opening parks focus on the anchor, then it moves into the first tab's rows.
 LaunchedEffect(open,active.id){if(open){advanced=false;returned=false;parked=true;stepped++}}
 /** LB/RB and LT/RT switch the tab in place: focus never passes through the rail, so the ring does not travel and no name tip shows. */
 fun step(delta:Int){
  val next=stepTab(tabs,active,delta)
  if(next.id==active.id)return
  ui.cue(Cue.PAGE);data.tab=next.id;advanced=false;returned=false
  // The rows being left are gone at the next frame: the anchor holds focus until the new ones are drawn.
  parked=true;runCatching{anchor.requestFocus()}
 }
 LaunchedEffect(stepped){if(stepped>0){
  repeat(2){withFrameNanos{}}
  if(!returned||!runCatching{advancedRow.requestFocus()}.getOrDefault(false))runCatching{rows.requestFocus()}
 }}
 /** Opens or leaves the Advanced rows: the anchor holds focus until the new rows are drawn. */
 fun showAdvanced(open:Boolean){advanced=open;returned=!open;parked=true;runCatching{anchor.requestFocus()};stepped++}
 // Advanced has its own list position so Back can focus the opener at its old scroll position.
 val mainScroll=remember(active.id){LazyListState()}
 val scroll=if(advanced)remember(active.id){LazyListState()} else mainScroll
 val scope=rememberCoroutineScope();val focusManager=LocalFocusManager.current
 val assets=page?.let{rememberPageAssets(app.art,game.hostId,it,active.sections+menuHere,jobs,app.ui.post)}
 val all=playing?.let{gameSettingsRows(it,c)}.orEmpty()
 // The tab just switched to shows its name for a moment.
 var tip by remember{mutableStateOf(false)}
 LaunchedEffect(active.id,open){if(open){tip=true;kotlinx.coroutines.delay(1200);tip=false}}
 // The anchor takes focus only while parked: a focused row that leaves (Pause, once the download ends) hands it to the rows.
 PanelSheet(open,PANEL_WIDTH,{if(advanced){ui.cue(Cue.BACK);showAdvanced(false)} else onClose()},anchor,rows){
  Column(Modifier.fillMaxSize().onKeyEvent{e->
   val d=when(e.key){Key.ButtonL1,Key.ButtonL2->-1;Key.ButtonR1,Key.ButtonR2->1;else->return@onKeyEvent false}
   if(e.type==KeyEventType.KeyDown)step(d)
   true
  }){
   Row(Modifier.weight(1f).fillMaxWidth().padding(top=10.dp)){
    // The rail shows where you are; it never takes focus. Over the rows, so a tab's name can float on them.
    Column(Modifier.zIndex(1f).width(TAB+RAIL_PAD*2).fillMaxHeight()
     .padding(RAIL_PAD),verticalArrangement=Arrangement.spacedBy(4.dp)){
     tabs.forEach{t->key(t.id){RailTab(t,t.id==active.id,tip,Modifier.weight(1f,fill=false))}}
    }
    Box(Modifier.width(1.dp).fillMaxHeight().padding(bottom=16.dp).background(Tv.Line))
    BoxWithConstraints(Modifier.weight(1f).fillMaxHeight()){
    val columns=pageCardColumns(maxWidth-26.dp)
    // When rows change, the anchor keeps focus inside the sheet.
    Box(Modifier.size(1.dp).focusRequester(anchor).focusProperties{canFocus=parked}
     .onFocusChanged{if(it.isFocused)anchorHeld[0]=true else if(anchorHeld[0]){anchorHeld[0]=false;parked=false}}
     .onKeyEvent{e->e.key==Key.DirectionLeft||e.key==Key.DirectionRight||e.key==Key.DirectionUp||e.key==Key.DirectionDown}.focusable())
    // The rows: Up and Down stay among them (past an end they show the rest of a long text);
    // Left on a row that does not use it does nothing.
    LazyColumn(Modifier.fillMaxSize().focusRequester(rows)
     .focusProperties{onExit={if(requestedFocusDirection==FocusDirection.Up||requestedFocusDirection==FocusDirection.Down)cancelFocusChange()}}
     .focusGroup()
     .onKeyEvent{e->
      when(e.key){
       Key.DirectionLeft->true
       Key.DirectionUp,Key.DirectionDown->{
        val dir=if(e.key==Key.DirectionUp)FocusDirection.Up else FocusDirection.Down
        if(e.type==KeyEventType.KeyDown&&!focusManager.moveFocus(dir))scope.launch{
         val distance=scroll.layoutInfo.viewportSize.height*0.6f
         scroll.animateScrollBy(if(dir==FocusDirection.Up)-distance else distance)
        }
        true
       }
       else->false
      }
     },state=scroll,contentPadding=PaddingValues(start=12.dp,end=14.dp,top=8.dp,bottom=14.dp),
     verticalArrangement=Arrangement.spacedBy(6.dp)){
     data.note?.let{note->item("note"){Txt(note,Tv.Caption.copy(color=Tv.Warn),Modifier.padding(start=4.dp),maxLines=2)}}
     if(playing!=null){
      if(advanced)item("advanced:heading"){Heading("Advanced",first=true)}
      items(all.filter{it.advanced==advanced},key={"setting:${it.key}"}){row->
       Column(verticalArrangement=Arrangement.spacedBy(6.dp)){
        SpecControl(row.spec)
        row.note?.let{Txt(it,Tv.Hint,Modifier.padding(start=12.dp),maxLines=2)}
        if(row.key==PAD_ROW){if(app.hostValues.controllerTypeChanged(game))LinkRow("Changed for this game","Reset"){app.hostValues.changeControllerType(game,null)} else Txt("Default",Tv.Hint,Modifier.padding(start=12.dp),maxLines=1)}
        else if(row.key==LAYOUT_ROW){if(app.hostValues.layoutChanged(game))LinkRow("Changed for this game","Reset"){app.hostValues.changeLayout(game,null)} else Txt("Default",Tv.Hint,Modifier.padding(start=12.dp),maxLines=1)}
        else if(app.games.custom(title,row.key))LinkRow("Changed for this game","Reset"){app.hostValues.reset(title,game,row.key);rebuilt()}
        else Txt("Default",Tv.Hint,Modifier.padding(start=12.dp),maxLines=1)
       }
      }
      if(!advanced&&all.any{it.advanced})item("advanced:open"){
       SpecControl(RowSpec.Link("game:advanced",SettingInfo("Advanced",""),"",open={showAdvanced(true)}),Modifier.focusRequester(advancedRow))
      }
      if(!advanced&&app.games.custom(title))item("defaults"){
       LinkRow("Use defaults","",Modifier.padding(top=8.dp)){app.hostValues.reset(title,game);rebuilt()}
      }
     }
     when(active.id){
      "maintenance"->item("maintenance"){Column(verticalArrangement=Arrangement.spacedBy(6.dp)){MaintenanceTab(app,title,game,target,data)}}
      "advanced"->item("advanced:host"){Column(verticalArrangement=Arrangement.spacedBy(6.dp)){AdvancedTab(app,game)}}
      "about"->item("about"){Column(verticalArrangement=Arrangement.spacedBy(6.dp)){AboutTab(app,title,game)}}
     }
     if(page!=null){
      for(section in active.sections){
       lazyGamePageSection(oneHeading(section),page,target,data,lock,game.running,launch,columns,assets)
      }
      if(menuHere.isNotEmpty())item("actions"){Heading("Actions")}
      for(section in menuHere)lazyGamePageSection(section,page,target,data,lock,game.running,launch,columns,assets)
     }
    }
    }
   }
  }
 }
}

/** A rail tab's id for one of the overlay's tabs, apart from the host page's own. */
private fun playTabId(tab:PlayTab)="play:${tab.name.lowercase()}"

/** One rail entry, lower when the tabs need the room: its icon; the open tab is tinted and briefly shows its name beside it (VerticalTabs.svelte `.icon`, `.tab-tip`). */
@Composable
private fun RailTab(t:PageTab,selected:Boolean,tip:Boolean,modifier:Modifier){
 Box(modifier){
  Box(Modifier.size(TAB)
   .clip(RoundedCornerShape(Tv.ControlRadius)).background(if(selected)Tv.AccentSoft else Tv.Surface),contentAlignment=Alignment.Center){
   SettingIcon(t.icon,20.dp,if(selected)Tv.Foreground else Tv.Muted)
  }
  // The open tab's name floats right of its icon for a moment after a switch, over the rows, taking no room.
  if(selected&&tip)Txt(t.label,Tv.Caption.copy(color=Tv.Foreground,fontWeight=FontWeight.Bold),Modifier
   .layout{m,_->val p=m.measure(Constraints());layout(0,0){p.placeRelative((TAB+RAIL_PAD).roundToPx(),(TAB.roundToPx()-p.height)/2)}}
   .clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Raised).border(1.dp,Tv.Line,RoundedCornerShape(Tv.ControlRadius)).padding(horizontal=8.dp,vertical=4.dp))
 }
}

/** A group's heading in a tab (desktop UI-Group); the first sits at the top. */
@Composable
private fun Heading(text:String,first:Boolean=false)=SettingSection(text,modifier=if(first)Modifier else Modifier.padding(top=10.dp))

/** The installation's job on its host, then Hide or Show (every game has it). */
@Composable
private fun MaintenanceTab(app:TvApp,title:Title,game:Game,target:PageTarget,data:GamePanelData){
 val model=app.model
 val listed=jobFor(game,model.jobs(game.hostId))
 // Uninstalling shows at once after the confirmation and while the host's job runs, in place of Uninstall.
 val removing=uninstalling(game,listed,model.uninstallAsked(game))
 val job=listed?.takeIf{it.id.isNotEmpty()&&model.online(game.hostId)&&it.kind!="uninstall"}
 val actions=job?.let(::coverJobActions)?.takeIf{it.toggle!=null||it.cancel}
 if(job!=null&&actions!=null){
  Heading(job.extension?.let{job.displayTitle}?:"Installation",first=true)
  val status=coverStatus(job).let{s->listOfNotNull(s.label,s.percent?.takeUnless{s.busy}?.let{"$it%"}).joinToString(" ")}
  actions.toggle?.let{PanelValue(it,status){data.job(target,if(it=="Pause")"pause" else "resume",job)}}
  // Cancel asks first, about this job only: one that ended or was replaced takes its question with it.
  var cancelling by remember(game.hostId,job.id){mutableStateOf(false)}
  if(actions.cancel)PanelValue("Cancel",if(actions.toggle==null)status else ""){cancelling=true}
  if(cancelling&&actions.cancel)CancelWindow(title.name,job,{cancelling=false}){cancelling=false;data.job(target,"cancel",job)}
 }
 // Uninstall asks first; focus starts on Cancel, as on the desktop.
 var asking by remember(game.hostId,game.id){mutableStateOf(false)}
 val removable=!removing&&canUninstall(game,listed,model.online(game.hostId))
 if(removable||removing)Heading("Installation",first=actions==null)
 if(removing)PanelRow("Uninstalling"){Spinner(16.dp,Tv.Muted)}
 else if(removable)PanelRow("Uninstall",ink=Tv.Danger,onClick={asking=true})
 // A dialog hidden because the copy stopped qualifying must not come back by itself.
 LaunchedEffect(removable){if(!removable)asking=false}
 if(asking&&removable)ConfirmWindow(uninstallQuestion(title.name),"Uninstall",listOf(UNINSTALL_LOST),close={asking=false}){
  asking=false
  // A second send is refused: the row turns into Uninstalling until the job ends or the host says no.
  model.askUninstall(game)
  // The host may ask about the saves it cannot simply remove: read now, its window opens over this panel.
  data.uninstall(target,game){ok->if(ok)app.asks.askAbout(game.hostId,game.id) else model.uninstallAskEnded(game)}
 }
 Heading("Library",first=actions==null&&!removable&&!removing)
 // Hide and Show act on the whole title (every copy), as on the desktop.
 PanelValue(if(title.hidden)"Show" else "Hide",""){
  model.mark(title,hidden=!title.hidden){who->data.note="$who could not save it";app.ui.cue(Cue.ERROR)}
 }
}

/** The host for this copy. Source settings occupy their served tabs. */
@Composable
private fun AdvancedTab(app:TvApp,game:Game){
 Heading("Game copy",first=true)
 PanelValue("Host",app.model.host(game.hostId)?.name?:"Host")
}

/** Plain text, no cards (AboutTab.svelte): the cover, name and origin, the facts in sections, the description. */
@Composable
private fun AboutTab(app:TvApp,title:Title,game:Game){
 val host=app.model.host(game.hostId)?.name.orEmpty()
 val px=with(LocalDensity.current){64.dp.roundToPx()}
 val cover=rememberArt(app.art,game,ArtKind.COVER,px,app.ui.post)
 Row(Modifier.padding(top=4.dp,bottom=4.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(14.dp)){
  Box(Modifier.size(64.dp,96.dp).clip(ArtShape).background(Tv.Raised)){
   if(cover!=null)Image(cover,null,Modifier.fillMaxSize(),contentScale=ContentScale.Crop,filterQuality=FilterQuality.Low)
  }
  Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(6.dp)){
   Txt(title.name,Tv.ItemTitle,maxLines=2)
   Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
    SourceMark(game.source,Modifier.size(16.dp),installed=game.installed)
    Txt(listOf(sourceName(game.source),host).filter{it.isNotEmpty()}.joinToString("  ·  "),Tv.Caption.copy(fontWeight=FontWeight.SemiBold))
   }
  }
 }
 aboutSections(game.source,game.facts,host,game.installed).forEach{(name,lines)->
  Txt(name.uppercase(),Tv.Hint.copy(fontWeight=FontWeight.Bold,letterSpacing=Tv.Hint.fontSize*0.09f),Modifier.padding(start=4.dp,top=10.dp))
  lines.forEach{(label,value)->AboutLine(label,value)}
 }
 if(game.facts.description.isNotEmpty()){
  Txt("DESCRIPTION",Tv.Hint.copy(fontWeight=FontWeight.Bold,letterSpacing=Tv.Hint.fontSize*0.09f),Modifier.padding(start=4.dp,top=10.dp))
  // Focusable, so a long description scrolls into view line by line.
  Box(Modifier.fillMaxWidth().tvFocus(null,radius=Tv.ControlRadius,grow=0.01f).padding(4.dp)){
   Txt(game.facts.description,Tv.Row.copy(lineHeight=Tv.Row.fontSize*1.55f),maxLines=40)
  }
 }
}

/** One fact: name left, value beside it, a thin line under it. Takes focus so the tab scrolls. */
@Composable
private fun AboutLine(label:String,value:String){
 Column(Modifier.fillMaxWidth().tvFocus(null,radius=Tv.ControlRadius,grow=0.01f)){
  Row(Modifier.padding(horizontal=4.dp,vertical=8.dp),horizontalArrangement=Arrangement.spacedBy(12.dp)){
   Txt(label,Tv.Row.copy(color=Tv.Muted),Modifier.width(110.dp))
   Txt(value,Tv.Row,Modifier.weight(1f),maxLines=2)
  }
  Spacer(Modifier.fillMaxWidth().height(1.dp).background(Tv.Foreground.copy(alpha=0.07f)))
 }
}

/** The uninstall question and what it loses, worded as on the desktop. */
internal fun uninstallQuestion(name:String)="Uninstall $name?"
internal const val UNINSTALL_LOST="Setup changes are lost. Mods and other files you added stay."
