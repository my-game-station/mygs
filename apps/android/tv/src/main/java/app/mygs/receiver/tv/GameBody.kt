package app.mygs.receiver.tv

import app.mygs.ui.tr
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.State
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mygs.core.art.*
import app.mygs.core.library.*
import app.mygs.core.panel.*
import app.mygs.core.stream.*
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.ui.*
import app.mygs.ui.TellOpened
import app.mygs.core.settings.AppLanguage
import app.mygs.receiver.BuildConfig
import app.mygs.core.stream.QuestionChoice
import app.mygs.ui.MygsColors
import app.mygs.ui.R
import app.mygs.ui.askTitle
import app.mygs.core.join.Roster
import app.mygs.ui.JobCoverArt
import app.mygs.ui.CoverSizes

/**
 * One game's page state for this composition: the shown copy, its served page, and the page's open panels, prompt and
 * note. Built by [rememberGameBody]; the game page and the Shelf draw it with [gameBodyItems] and [GameBodyLayers].
 */
class GameBodyState internal constructor(
 private val app:TvApp,
 val title:Title,
 val game:Game,
 val online:Boolean,
 val hostName:String?,
 val target:PageTarget,
 val page:Page?,
 val panel:GamePanelData,
 val install:InstallTracker,
 /** The copy's job its host lists (a download, update or verify): the page's status and its Pause, Resume, Retry and Cancel. */
 val job:GameJob?,
 val ended:Phase.Ended?,
 val assets:PageAssets?,
 val hero:PageSection?,
 val heroItem:PageItem?,
 val banners:List<PageSection>,
 val lock:String?,
 val wake:Boolean,
 variantsState:MutableState<Boolean>,
 moreState:MutableState<Boolean>,
 noteState:MutableState<String?>,
 promptState:MutableState<String?>,
){
 var variantsOpen by variantsState
 var moreOpen by moreState
 var note by noteState
 var prompt by promptState
 val main=mainAction(game,online)
 /** What the listed job offers in Download's place; null when Download stands there: a stopped job that does not hold it back is no job here. */
 val held=job?.takeUnless{canAskDownload(installing=false,it)}?.let{pageJobActions(it,installed=false)}
 val entry=gameEntry(main,wake,held)

 /** Starts the shown copy with a page action, when it is still listed, stopped and its host is online. */
 fun launch(action:String){
  val model=app.model
  val copy=model.views.firstOrNull{it.host.id==target.hostId}?.games?.firstOrNull{it.id==target.id}
  if(copy!=null&&!copy.running&&model.online(copy.hostId))app.play(title,copy,action)
 }

 fun install(launcher:String?=null){
  // A second A while the first is on its way would ask the host twice.
  if(!install.start())return
  app.model.install(game,launcher,install::asked){ok->
   // Success shows on the cover and the button; only a failure is told here.
   if(!ok){note=installNote(false,hostName,code=app.model.installRefusal);install.failed();app.ui.cue(Cue.ERROR)}
  }
 }

 /** Download asks first, naming the device it installs on; never while the copy has a job. */
 fun askInstall(){if(canAskDownload(install.installing,job))prompt="install"}

 /** Pause, Resume, Retry or Cancel the copy's job, as Maintenance does. */
 fun jobAction(action:String){job?.let{panel.job(target,action,it)}}

 fun like()=app.model.mark(title,favorite=!title.favorite){who->note="$who could not save it";app.ui.cue(Cue.ERROR)}

 /** What the main button does: Wake a sleeping host, else Play, Resume or Install. False when the game has none. */
 fun runMain():Boolean{
  when{
   wake->app.model.wakeHost(game.hostId)
   main==MainAction.PLAY||main==MainAction.RESUME->app.play(title,game)
   main==MainAction.INSTALL->askInstall()
   else->return false
  }
  return true
 }
}

/** The game that ended is the one of page [key]: only that page clears its note and question as it goes. */
internal fun endedOn(phase:Phase,key:String)=(phase as? Phase.Ended)?.title?.key==key

/** The state of the game page for [key], which the owner has [opened] or only selected on the Shelf; null when the title is no longer on the hosts. */
@Composable
fun rememberGameBody(app:TvApp,key:String,updateBackdrop:Boolean=true,active:Boolean=true,opened:()->Boolean={true}):GameBodyState?{
 val model=app.model;val nav=app.nav
 // The ids of the copies this page has shown: it stays with them when the copy in its key leaves.
 val seen=remember(key){HashSet<String>()}
 val title=titleFor(model.titles,key,seen)?:return null
 title.copies.mapTo(seen){it.id}
 val game=title.best(model.playFirst,model::online)
 if(active)TellOpened(model,key,game,{app.player.active},opened)
 val variantsOpen=remember(key){mutableStateOf(false)}
 val moreOpen=remember(key){mutableStateOf(false)}
 val locale=remember(Strings.revision){AppLanguage.tag}
 val panel=remember(key,locale){GamePanelData(app,locale)}
 val target=PageTarget.game(game.hostId,game.id)
 val page=panel.pageFor(target)
 if(updateBackdrop)LaunchedEffect(game){nav.backdrop=game}
 val ended=app.player.phase as? Phase.Ended
 if(active)LaunchedEffect(ended){ended?.takeIf{it.title.key==key&&it.message!=null}?.let{model.refreshHost(it.game.hostId)}}
 val note=remember(target){mutableStateOf(ended?.endedNote(key))}
 val install=remember(target){InstallTracker()}
 val prompt=remember(target,game.running){mutableStateOf<String?>(null)}
 DisposableEffect(panel){onDispose{panel.close()}}
 if(active)DisposableEffect(key){onDispose{if(endedOn(app.player.phase,key))app.player.acknowledge()}}
 val host=model.host(game.hostId)
 val online=model.online(game.hostId)
 val jobs=model.jobs(game.hostId)
 val jobStates=jobs.map{it.id to it.state}
 if(active)LaunchedEffect(panel,target,online,moreOpen.value,game.running,jobStates){panel.load(target,online)}
 // This game's own values for this TV, read from the copy's host while its page is open.
 if(active)LaunchedEffect(title.key,game.hostId,game.id,online){if(online)app.hostValues.refreshLater(title,game)}
 val hero=page?.sectionsFor("hero").orEmpty().firstOrNull{section->section.items.any{it.kind=="button"}}
 val heroItem=remember(hero){hero?.items?.firstOrNull{it.kind=="button"}?.let{it.copy(icon=it.icon?:hero.icon)}}
 val banners=page?.sectionsFor("banner").orEmpty()
 val assets=page?.let{rememberPageAssets(app.art,game.hostId,it,listOfNotNull(hero)+banners,jobs,app.ui.post)}
 val lock=if(!online)"${host?.name?:"The host"} is offline" else null
 // A started install's job gives the button back when it fails or leaves the host's list (cancelled).
 val job=jobFor(game,jobs)
 val listed=pageJob(job)
 // Keyed on the job too: a retried install that fails again is a new job with the same state.
 if(active)LaunchedEffect(target,job?.id,job?.state){install.job(job?.state)}
 // A running game shows where it plays and who plays it (the host's controller roster), in the head and the Shelf's details.
 val lifecycle=androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
 if(active)LaunchedEffect(game.hostId,game.isPlaying){if(game.isPlaying)lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){while(true){app.pollRoster(game.hostId);kotlinx.coroutines.delay(3000)}}}
 val wake=model.offline(game.hostId)&&model.canWake(game.hostId)
 return remember(app,title,game,online,host?.name,target,page,panel,install,listed,ended,assets,hero,heroItem,banners,lock,wake,
  variantsOpen,moreOpen,note,prompt){
  GameBodyState(app,title,game,online,host?.name,target,page,panel,install,listed,ended,assets,hero,heroItem,banners,lock,wake,
   variantsOpen,moreOpen,note,prompt)
 }
}

/**
 * The game's list items: Wake (only with [cover]; without it Wake is the first button), the head, on the Shelf its details
 * (seats and description), then the page's banners. [armed] draws the main button with the focus look's tint; [focusPrefix] is the remembered screen name.
 * [onButtons] hears the buttons row gain (true) and lose (false) focus. [shelf] is the Shelf's morph, and [area] the
 * Shelf's height: its head anchors the facts footer above the bottom edge, and its details come in only through the morph.
 * [enter] is put on the game's own first button (Wake, its main action, else More), for the Shelf to focus it directly.
 */
fun LazyListScope.gameBodyItems(app:TvApp,body:GameBodyState,cover:Boolean,armed:Boolean,focusPrefix:String,columns:Int,shelf:ShelfMorph?=null,area:Dp=0.dp,enter:FocusRequester?=null,includeHead:Boolean=true,onButtons:(Boolean)->Unit){
 val game=body.game
 val more=shelf?.details?:Modifier
 if(cover&&body.wake)item(key="wake"){
  InfoRow("Wake",app.model.wakeStatus[game.hostId].orEmpty(),Modifier.remembered(focusPrefix,"wake",first=body.entry=="wake")){app.model.wakeHost(game.hostId)}
 }
 if(includeHead)item(key="head"){
  Head(app,body,cover,armed,focusPrefix,shelf,area,enter,onButtons)
 }
 // On the Shelf at rest, only the items composed ahead so far ([ShelfMorph.staged]).
 val laid=if(shelf==null)Int.MAX_VALUE else shelfStaged(shelf.expanded,shelf.staged,1+body.banners.size)
 if(!cover&&laid>=1)item(key="details"){
  val frost=if(shelf!=null)LocalHomeFrost.current else null
  val roster=app.rosters[game.hostId]?.takeIf{game.isPlaying&&it.running}
  Column(Modifier.fillMaxWidth().then(more).then(frost?.run{Modifier.aroundMenu(outset=16.dp)}?:Modifier)){
   Seats(app,body,roster,0.dp)
   Description(game,if(roster!=null)20.dp else 0.dp)
  }
 }
 val page=body.page
 if(page!=null)for(section in body.banners.take((laid-1).coerceAtLeast(0))){
  val shown=oneHeading(section)
  lazyGamePageSection(shown,page,body.target,body.panel,body.lock,game.running,body::launch,columns,body.assets){
   val frost=if(shelf!=null)LocalHomeFrost.current else null
   more.then(frost?.run{Modifier.aroundMenu(outset=16.dp)}?:Modifier)
  }
 }
}

/** The game's layers over the page: Variants, More, the install and close prompts and the host's launch question. */
@Composable
fun GameBodyLayers(app:TvApp,body:GameBodyState,focusPrefix:String="game:${body.title.key}"){
 val nav=app.nav
 val title=body.title;val game=body.game
 GameVariants(app,body,focusPrefix=="shelf"&&BuildConfig.LAUNCHER)
 // More is composed only while it is open or sliding: closed, its settings tabs and rows were built again on every
 // recomposition of the page (the Shelf's per game). Composed shut for a frame first, so it still slides in.
 val more=remember(title.key){mutableStateOf(false)};val moreShown=remember(title.key){mutableStateOf(false)}
 LaunchedEffect(title.key,body.moreOpen){
  if(body.moreOpen){more.value=true;androidx.compose.runtime.withFrameNanos{};moreShown.value=true}
  else{moreShown.value=false;kotlinx.coroutines.delay(Motion.DRILL+100L);more.value=false}
 }
 if(more.value)GamePanel(app,moreShown.value,title,game,body.target,body.page,body.panel,body::launch){body.moreOpen=false}
 val playing=playingDevice(game.now?.device,app.rosters[game.hostId],game,body.hostName)?:"another device"
 /** The question goes and the page's first button has focus: what asked may be gone by then. */
 fun answered(){body.prompt=null;nav.focus[focusPrefix]="main";nav.windowFocus++}
 if(body.prompt=="close")ConfirmWindow("Close ${title.name}?","Close game",listOf("Playing on $playing","$playing's stream ends. Unsaved progress may be lost."),close={body.prompt=null}){
  answered();body.note="Closing ${title.name}"
  app.closeGame(game.hostId){why->body.note=why?:"${title.name} closed";if(why!=null)app.ui.cue(Cue.ERROR)}
 }
 val on=body.hostName?:"the host"
 if(body.prompt=="install")ConfirmWindow("Download on $on?","Download",listOf(title.name),danger=false,close={body.prompt=null}){answered();body.install()}
 // Cancel asks first, as on Downloads.
 val cancellable=body.job?.let{pageJobActions(it,installed=false).cancel}==true
 // The job ended or left elsewhere while asking: close the question rather than keep it for the copy's next job.
 LaunchedEffect(cancellable){if(!cancellable&&body.prompt=="cancel")answered()}
 val cancelling=body.job?.takeIf{body.prompt=="cancel"&&cancellable}
 if(cancelling!=null)CancelWindow(title.name,cancelling,::answered){answered();body.jobAction("cancel")}
 body.install.launcher?.let{q->ExtensionWindow(title.name,q){answer->
  body.install.asked(null)
  if(answer!=null){answered();body.install(answer)}
 }}
 body.ended?.takeIf{it.title.key==title.key}?.let{e->EndedQuestion(app,e){app.player.dismissQuestion();nav.windowFocus++}}
}

@Composable
private fun GameVariants(app:TvApp,body:GameBodyState,defer:Boolean){
 SidePanel(body.variantsOpen,"Variants",{body.variantsOpen=false},deferWhenClosed=defer){
  VariantRows(app,body.title,body.game){app.model.rememberVariant(body.title,it);body.variantsOpen=false}
 }
}

/** What the question says: its own lines, then once what its answers add (the other side is backed up first). */
internal fun questionLines(lines:List<String>,choices:List<QuestionChoice>)=lines+choices.map{it.detail}.filter{it.isNotEmpty()}.distinct()

/** The host's launch question after [e]: answering starts the same copy again with the chosen action; [close] cancels. */
@Composable
fun EndedQuestion(app:TvApp,e:Phase.Ended,close:()->Unit){
 val q=e.question?:return
 val on=app.model.host(e.game.hostId)?.name
 val choices=q.choices(on?:"this host")
 // The answer it opens on: the first, or Cancel when that one replaces progress (docs/design.md section 6).
 val start=if(q.opensOnCancel)choices.size else 0
 val answers=choices.mapIndexed{i,c->PairAction(c.label,if(i==0&&start==0)ButtonKind.PRIMARY else ButtonKind.SECONDARY){app.play(e.title,e.game,c.id)}}
 AnswerWindow(q.title,answers+PairAction("Cancel",ButtonKind.SECONDARY,close),start,close,key=e){
  questionLines(q.lines(on?:"The host"),choices).forEach{Txt(it,Tv.Row.copy(textAlign=androidx.compose.ui.text.style.TextAlign.Center),Modifier.fillMaxWidth(),2)}
  PairLine(e.title.name)
 }
}

@Composable
private fun Head(app:TvApp,body:GameBodyState,cover:Boolean,armed:Boolean,prefix:String,shelf:ShelfMorph?,area:Dp,enter:FocusRequester?,onButtons:(Boolean)->Unit){
 if(shelf!=null){
  ShelfGameHead(app,body,armed,prefix,shelf,area,enter,onButtons)
  return
 }
 val title=body.title;val game=body.game;val online=body.online;val hostName=body.hostName
 // On the Shelf the cover keeps focus: no button takes it on its own as the details follow the covers.
 val entry=body.entry.takeIf{cover}
 // A failed uninstall says why on the game; Maintenance keeps Uninstall.
 val failure=uninstallFailure(jobFor(game,app.model.jobs(game.hostId)))
 val note=body.note?:body.panel.note.takeIf{body.page!=null&&!body.moreOpen}?:failure
 val error=body.ended?.message?:failure
 val errorColor=body.ended?.tone?.let(MygsColors::forTone)?:Tv.Danger
 val roster=app.rosters[game.hostId]?.takeIf{game.isPlaying&&it.running}
 val logo=title.copies.firstOrNull{it.hasLogo}?:game
 val buttons=@Composable{Buttons(app,body,cover,armed,prefix,entry,enter,{true},onButtons)}
 // Recovery lives on the Play row (docs/design.md section 7).
 val noteLine=@Composable{pageLine(note,asked(app,game))?.let{Spacer(Modifier.height(14.dp));Txt(it,Tv.Row.copy(color=if(it==error)errorColor else Tv.Muted),maxLines=2)}}
 val reason=@Composable{if(game.facts.reason.isNotEmpty()){Spacer(Modifier.height(6.dp));Txt(game.facts.reason,Tv.Row.copy(color=Tv.Warn))}}
 Row(Modifier.fillMaxWidth().padding(top=20.dp),horizontalArrangement=Arrangement.spacedBy(36.dp)){
  CoverBox(app,title,game)
  Column(Modifier.weight(1f).padding(top=8.dp)){
   TitleArt(app,logo,Modifier.height(144.dp).widthIn(max=380.dp).fillMaxWidth(),Alignment.CenterStart,fade=true)
   Spacer(Modifier.height(10.dp))
   Row(horizontalArrangement=Arrangement.spacedBy(8.dp),verticalAlignment=Alignment.CenterVertically){
    if(game.isPlaying)PlayingChip(playingDevice(game.now?.device,roster,game,hostName)?.let{"Playing on $it"}?:"Playing")
    else titleLine(game,hostName,online)?.let{Chip(it,Tv.Muted)}
    // A ready game's title line is empty and covers no longer name the host: the host is told here, except while it plays.
    if(!game.isPlaying&&game.ready&&online)hostName?.let{Chip(it,Tv.Muted){Image(painterResource(R.drawable.ic_monitor),null,Modifier.size(14.dp),colorFilter=ColorFilter.tint(Tv.Muted))}}
    Chip(sourceName(game.source),Tv.Muted)
   }
   factsLine(game.facts).takeIf{it.isNotEmpty()}?.let{Spacer(Modifier.height(12.dp));Txt(it,Tv.Row.copy(color=Tv.Muted))}
   playLine(game)?.let{Spacer(Modifier.height(6.dp));Txt(it,Tv.Row.copy(color=Tv.Muted))}
   reason()
   Spacer(Modifier.height(24.dp))
   buttons()
   Seats(app,body,roster,22.dp)
   noteLine()
   if(!online&&hostName!=null){Spacer(Modifier.height(14.dp));Txt("$hostName is offline",Tv.Row.copy(color=Tv.Warn))}
   Description(game,20.dp)
  }
 }
}

/** The Shelf lays the info out beside the cover, then its layers move the info and the cover to their rest slots. */
@Composable
internal fun ShelfGameHead(app:TvApp,body:GameBodyState,armed:Boolean,prefix:String,shelf:ShelfMorph,area:Dp,enter:FocusRequester?,
 onButtons:(Boolean)->Unit,live:()->Boolean={true},ready:List<State<Boolean>>?=null){
 val launcher=BuildConfig.LAUNCHER
 val coverWidth=shelfCoverWidth(area)
 val frost=LocalHomeFrost.current
 val menu=LocalShelfGameMenu.current
 val keepArt=remember(frost){{frost?.anchor==GAME_FROST_ANCHOR}}
 val artwork=remember(frost,keepArt){frost?.run{Modifier.aroundMenu(keepArt,outset=16.dp)}?:Modifier}
 val cover=remember(shelf,artwork,menu){shelf.cover.then(artwork).then(menu?.run{Modifier.track(ShelfGameMenu.Artwork.DETAILS_COVER)}?:Modifier)}
 val logo=remember(artwork,menu){artwork.then(menu?.run{Modifier.track(ShelfGameMenu.Artwork.LOGO)}?:Modifier)}
 val soften=remember(frost){frost?.run{Modifier.aroundMenu(outset=16.dp)}?:Modifier}
 val softenButtons=remember(frost){frost?.run{Modifier.aroundMenu(outset=20.dp)}?:Modifier}
 val info=remember(shelf,coverWidth,area){shelf.column.then(shelf.info(coverWidth+SHELF_COVER_GAP,area))}
 val height=if(!launcher)Modifier.heightIn(min=if(shelf.laidOut)0.dp else area) else remember(shelf,area){
  Modifier.layout{m,c->
   val min=if(shelf.laidOut)c.minHeight else area.roundToPx().coerceIn(c.minHeight,c.maxHeight)
   val p=m.measure(c.copy(minHeight=min));layout(p.width,p.height){p.placeRelative(0,0)}
  }
 }
 val active=remember(app,live){{live()&&(!launcher||app.nav.homeRow==HomeRow.GAMES)}}
 Column(Modifier.fillMaxWidth().padding(horizontal=SHELF_INFO_START).then(height)){
  Row(Modifier.padding(top=SHELF_PAGE_TOP),horizontalArrangement=Arrangement.spacedBy(SHELF_COVER_GAP)){
   Box(shelf.place){
    ShelfHeadPart(ready,ShelfHeadPart.TITLE){
     CoverBox(app,body.title,body.game,coverWidth,cover,big=shelf.expanded)
    }
   }
   Column(Modifier.weight(1f).then(info)){
    ShelfHeadPart(ready,ShelfHeadPart.TITLE){ShelfTitle(app,body.title,shelf,logo)}
    Spacer(Modifier.height(SHELF_LOGO_GAP))
    ShelfHeadPart(ready,ShelfHeadPart.TAGS){ShelfTags(app,body.game,body.hostName,soften)}
    Spacer(Modifier.height(SHELF_HEAD_GAP))
    ShelfHeadPart(ready,ShelfHeadPart.BUTTONS){
     if(!launcher)Buttons(app,body,false,armed,prefix,null,enter,active,onButtons)
     else ShelfButtonsWithStatus(
      Modifier.fillMaxWidth().then(softenButtons),
      buttons={Buttons(app,body,false,armed,prefix,null,enter,active,onButtons,live)},
      status={ShelfHeadStatus(app,body)},
     )
    }
    Spacer(Modifier.height(SHELF_HEAD_GAP))
    ShelfHeadPart(ready,ShelfHeadPart.TAGS){
     Txt(factsRow(body.game),Tv.Row.copy(color=Tv.Muted),shelf.facts.then(soften))
    }
    if(!launcher)ShelfStatusLines(app,body)
   }
  }
 }
}

@Composable
private fun ShelfHeadPart(ready:List<State<Boolean>>?,part:ShelfHeadPart,content:@Composable ()->Unit){
 if(ready?.get(part.ordinal)?.value!=false)content()
}

@Composable
private fun ShelfTitle(app:TvApp,title:Title,shelf:ShelfMorph,modifier:Modifier){
 val expanded=shelf.expanded
 val logo=title.copies.firstOrNull{it.hasLogo}?:title.best(app.model.playFirst,app.model::online)
 val height=if(expanded)Modifier.height(SHELF_LOGO) else Modifier.heightIn(max=SHELF_LOGO)
 TitleArt(app,logo,modifier.then(height).widthIn(max=380.dp).fillMaxWidth(),Alignment.CenterStart,fade=expanded)
}

@Composable
private fun ShelfHeadStatus(app:TvApp,body:GameBodyState){
 val wake=app.model.wakeStatus[body.game.hostId]?.takeIf{body.wake&&it.isNotEmpty()}
 val failure=uninstallFailure(jobFor(body.game,app.model.jobs(body.game.hostId)))
 val note=body.note?:body.panel.note.takeIf{body.page!=null&&!body.moreOpen}?:failure
 Column(horizontalAlignment=Alignment.End,verticalArrangement=Arrangement.spacedBy(8.dp)){
  ShelfStatus(shelfStatuses(body.game.facts.reason,wake,note,body.ended?.message?:failure,asked(app,body.game)))
 }
}

@Composable
private fun ShelfStatusLines(app:TvApp,body:GameBodyState){
 val reason=body.game.facts.reason
 val wake=app.model.wakeStatus[body.game.hostId]?.takeIf{body.wake&&it.isNotEmpty()}
 val failure=uninstallFailure(jobFor(body.game,app.model.jobs(body.game.hostId)))
 val note=body.note?:body.panel.note.takeIf{body.page!=null&&!body.moreOpen}?:failure
 if(reason.isNotEmpty()){Spacer(Modifier.height(6.dp));Txt(reason,Tv.Row.copy(color=Tv.Warn))}
 if(wake!=null){Spacer(Modifier.height(14.dp));Txt(wake,Tv.Row.copy(color=Tv.Muted))}
 if(note!=null){
  val ink=if(note==(body.ended?.message?:failure))body.ended?.tone?.let(MygsColors::forTone)?:Tv.Danger else Tv.Muted
  Spacer(Modifier.height(14.dp));Txt(note,Tv.Row.copy(color=ink),maxLines=2)
 }
 asked(app,body.game)?.let{Spacer(Modifier.height(14.dp));Txt(it,Tv.Row.copy(color=Tv.Muted),maxLines=2)}
}

/** The open question about [game], by its title. */
private fun asked(app:TvApp,game:Game)=app.asks.about(game.hostId,game.id)?.let{askTitle(it)}
/** The game page's one line: what a press did or why it failed comes before an open [question]. */
internal fun pageLine(note:String?,question:String?)=note?:question

/** One status card on the Shelf: [text] in [level]'s colour. */
data class ShelfNote(val text:String,val level:NoticeLevel)
/**
 * The Shelf's status cards, top to bottom: why the game does not play ([reason], a warning), the host's wake progress,
 * then what a press just did ([note]; an [error] when it is the game's ended error) and the open [question].
 */
fun shelfStatuses(reason:String,wake:String?,note:String?,error:String?,question:String?=null)=listOfNotNull(
 ShelfNote(reason,NoticeLevel.WARNING).takeIf{reason.isNotEmpty()},
 wake?.let{ShelfNote(it,NoticeLevel.INFO)},
 note?.let{ShelfNote(it,if(it==error)NoticeLevel.ERROR else NoticeLevel.INFO)},
 question?.let{ShelfNote(it,NoticeLevel.INFO)},
)
/** A status card's ink: amber, red, or the neutral muted grey. */
internal fun statusInk(level:NoticeLevel)=when(level){NoticeLevel.WARNING->Tv.Warn;NoticeLevel.ERROR->Tv.Danger;NoticeLevel.INFO->Tv.Muted}
/** A status card's widest: about 600 px on a 1080p TV. */
internal val STATUS_W=300.dp

/** The Shelf's status cards stack upward, with an icon and wrapping text tinted by level. */
@Composable
private fun ShelfStatus(notes:List<ShelfNote>){
 if(notes.isEmpty())return
 Column(Modifier.widthIn(max=STATUS_W),verticalArrangement=Arrangement.spacedBy(8.dp),horizontalAlignment=Alignment.End){
  notes.forEach{n->
   val ink=statusInk(n.level)
   Row(Modifier.clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Surface.copy(alpha=0.9f)).background(ink.copy(alpha=0.12f)).padding(horizontal=12.dp,vertical=8.dp),
    verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)){
    Image(painterResource(if(n.level==NoticeLevel.INFO)R.drawable.ic_info else R.drawable.ic_shield_alert),null,Modifier.size(18.dp),colorFilter=ColorFilter.tint(ink))
    Txt(n.text,Tv.Row.copy(color=if(n.level==NoticeLevel.INFO)Tv.Foreground else ink),maxLines=Int.MAX_VALUE)
   }
  }
 }
}
/** The whole button group keeps its size, including when its buttons wrap onto a second row. */
@Composable
private fun ShelfButtonsWithStatus(modifier:Modifier,buttons:@Composable ()->Unit,status:@Composable ()->Unit){
 Layout(modifier=modifier,content={buttons();Box{status()}}){children,constraints->
  val row=children[0].measure(constraints.copy(minWidth=0,minHeight=0))
  val width=constraints.maxWidth
  val sideWidth=shelfStatusSideWidth(width,row.width,24.dp.roundToPx(),240.dp.roundToPx())
  val card=children[1].measure(Constraints(maxWidth=sideWidth?:width))
  val bottom=if(sideWidth!=null)row.height else -8.dp.roundToPx()
  layout(width,row.height){
   row.placeRelative(0,0)
   card.placeRelative(width-card.width,bottom-card.height)
  }
 }
}

internal fun shelfStatusSideWidth(width:Int,buttonsWidth:Int,gap:Int,minCardWidth:Int):Int? =
 (width-buttonsWidth-gap).takeIf{it>=minCardWidth}

/** Who plays the running game and where, with [top] above it; nothing when [roster] is null. */
@Composable
private fun Seats(app:TvApp,body:GameBodyState,roster:Roster?,top:Dp){
 if(roster==null)return
 val game=body.game
 Spacer(Modifier.height(top))
 Txt("Now playing",Tv.ItemTitle)
 Spacer(Modifier.height(10.dp))
 Box(Modifier.widthIn(max=900.dp)){TvSeats(roster){a,b->app.swapPlayers(game.hostId,a,b){it?.let{why->body.note=why;app.ui.cue(Cue.ERROR)}}}}
}

/** The game's description, with [top] above it; nothing when it has none. */
@Composable
private fun Description(game:Game,top:Dp){
 if(game.facts.description.isEmpty())return
 Spacer(Modifier.height(top))
 // MyGS Launcher: all of it, the details scroll and a cut would end mid-word.
 Txt(game.facts.description,Tv.Row.copy(color=Tv.Muted,lineHeight=Tv.Row.fontSize*1.4f),Modifier.widthIn(max=720.dp),maxLines=if(BuildConfig.LAUNCHER)Int.MAX_VALUE else 4)
}

/**
 * A section whose first item already names it (Trophies over its Trophies cards) shows that one heading, not two;
 * so does one that opens on a list, which draws its own heading (Installations over Installed copies).
 */
fun oneHeading(section:PageSection):PageSection{
 val first=section.items.firstOrNull()
 val named=first?.label.equals(section.title,ignoreCase=true)||(first?.kind=="rows"&&first.label.isNotBlank()&&first.values.isNotEmpty())
 return if(section.title!=null&&named)section.copy(title=null,icon=null) else section
}

/** The game's buttons: Wake (the Shelf's first), the main action, Close game, Variants, the hero's, More and the heart. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Buttons(app:TvApp,body:GameBodyState,cover:Boolean,armed:Boolean,prefix:String,entry:String?,enter:FocusRequester?,
 active:()->Boolean,onButtons:(Boolean)->Unit,live:(()->Boolean)?=null){
 val current=rememberUpdatedState(body)
 val title=body.title;val game=body.game;val first=body.entry
 @Composable fun button(item:String):Modifier{
  val focus=remember(active){Modifier.focusProperties{canFocus=active()}}
  // An unplaced warm button needs its real size but cannot register the live screen's focus or requester.
  if(live!=null)return remember(item,first,entry,enter,prefix,focus,active,live){
   focus.composed{
    if(!live())Modifier else Modifier.remembered(prefix,item,first=entry==item,active=active)
     .then(if(enter!=null&&item==first)Modifier.focusRequester(enter) else Modifier)
   }
  }
  val pin=remember(enter,item,first){if(enter!=null&&item==first)Modifier.focusRequester(enter) else Modifier}
  return focus.remembered(prefix,item,first=entry==item,active=active).then(pin)
 }
 FlowRow(Modifier.onFocusChanged{onButtons(it.hasFocus)}.focusGroup(),
  horizontalArrangement=Arrangement.spacedBy(14.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){
  val wakeButton=!cover&&body.wake
  if(wakeButton)TvButton("Wake",{app.model.wakeHost(current.value.game.hostId)},button("wake"),ButtonKind.PRIMARY,armed=armed)
  val main=button("main")
  val mainArmed=armed&&!wakeButton
  val play=remember(app,current){{val b=current.value;app.play(b.title,b.game)}}
  when(body.main){
   MainAction.RESUME->{
    // Playing on another device: Play here moves it to this TV; the group's table says, else an older host's roster.
    val roster=app.rosters[game.hostId]?.takeIf{it.running}
    val elsewhere=if(game.nowKnown)game.now?.yours==false else roster?.screen!=null&&!roster.screenYours
    TvButton(if(elsewhere)"Play here" else "Resume",play,main,ButtonKind.PRIMARY,Glyph.PLAY,armed=mainArmed)
   }
   MainAction.PLAY->{
    TvButton(playWord(game),play,main,ButtonKind.PRIMARY,Glyph.PLAY,busy=app.asks.starting(game.hostId,game.id),armed=mainArmed)
    body.job?.let{j->pageJobActions(j,installed=true).toggle?.let{JobToggle(it,{current.value.jobAction(jobAction(it))},button("job"))}}
   }
   // Nothing plays or downloads here: no Back button, B goes back (docs/design.md). A setup's own job keeps its controls.
   MainAction.INSTALL,MainAction.BACK->if(body.main==MainAction.INSTALL||body.online&&game.installState=="not_built"){
    // The listed job replaces Download (HeroActions.svelte); its first control takes the main button's place. One call
    // site for that slot, so the focused button stays the same node (and keeps focus) when Download turns into Pause.
    val a=body.held
    val busy=a==null&&body.install.installing
    val word=if(a==null)(if(body.main==MainAction.BACK)null else if(busy)"Starting" else "Download") else a.toggle?:"Cancel".takeIf{a.cancel}
    if(word!=null)TvButton(word,{val b=current.value;when(word){"Download","Starting"->b.askInstall();"Cancel"->b.prompt="cancel";else->b.jobAction(jobAction(word))}},
     main,if(a==null)ButtonKind.PRIMARY else ButtonKind.SECONDARY,jobGlyph(word),busy=busy,armed=mainArmed)
    if(a?.toggle!=null&&a.cancel)TvButton("Cancel",{current.value.prompt="cancel"},button("cancel"),glyph=Glyph.CLOSE)
   }
  }
  // A question about this copy, also one closed before.
  app.asks.about(game.hostId,game.id)?.takeIf{it.ask.question!=null}?.let{q->TvButton("Answer",{app.asks.openWindow(q)},button("answer"))}
  // The desktop's order (HeroActions.svelte): Variants for a title with several copies, More, the heart.
  if(canCloseGame(game))TvButton("Close game",{current.value.prompt="close"},button("close"),ButtonKind.DANGER,Glyph.CLOSE)
  if(title.copies.size>1)TvButton("Variants",{current.value.variantsOpen=true},button("variants"),glyph=Glyph.COPIES)
  val hero=body.hero;val heroItem=body.heroItem
  if(hero!=null&&heroItem!=null){
   val modifier=button("hero:${heroItem.id}")
   CompositionLocalProvider(LocalPageAssets provides body.assets){
    PageHeroButton(remember(heroItem,body.lock){heroItem.lockedForPage(body.lock)},modifier){
     val b=current.value;b.panel.press(b.target,hero.id,heroItem.id,b::launch)
    }
   }
  }
  TvButton("More",{val b=current.value;b.panel.tab=null;b.moreOpen=true},button("more"),glyph=Glyph.MORE)
  HeartButton(title.favorite,{current.value.like()},button("like"))
 }
}

/** The job's Pause, Resume or Retry, with the Downloads card's icons. */
@Composable
private fun JobToggle(word:String,onClick:()->Unit,modifier:Modifier,armed:Boolean=false)=
 TvButton(word,onClick,modifier,glyph=jobGlyph(word),armed=armed)

private fun jobGlyph(word:String)=when(word){"Download","Starting"->Glyph.DOWNLOAD;"Pause"->Glyph.PAUSE;"Resume"->Glyph.PLAY;"Cancel"->Glyph.CLOSE;else->Glyph.RETRY}

/** The feature route action for a toggle's word. */
private fun jobAction(word:String)=if(word=="Pause")"pause" else "resume"

/**
 * The Shelf's tags on one line: the store with its mark, the host, and the game's state there (Playing and where, a
 * download or update with its progress, Not installed, Offline). The host is here, not on the cover.
 */
@Composable
private fun ShelfTags(app:TvApp,game:Game,hostName:String?,modifier:Modifier){
 val roster=if(game.isPlaying)app.rosters[game.hostId]?.takeIf{it.running} else null
 val mark=Modifier.size(14.dp)
 Row(modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(8.dp),verticalAlignment=Alignment.CenterVertically){
  // An extension's own badge once fetched, as on its covers; else the store's mark.
  val badge=rememberBadge(app.art,game,42,app.ui.post)
  Chip(sourceName(game.source),Tv.Muted){
   SourceMark(game.source,mark,badge,installed=game.installed)
  }
  // A playing game names only the device it plays on, not its host.
  if(!game.isPlaying)hostName?.let{Chip(it,Tv.Muted){Image(painterResource(R.drawable.ic_monitor),null,mark,colorFilter=ColorFilter.tint(Tv.Muted))}}
  val job=jobFor(game,app.model.jobs(game.hostId))
  when{
   game.isPlaying->Chip(playingDevice(game.now?.device,roster,game,hostName)?.let{"Playing on $it"}?:"Playing",Tv.Ok){LiveDot(8.dp)}
   // A job shows on the cover only.
   job!=null->{}
   game.installState=="not_built"->titleLine(game,hostName,online=true)?.let{Chip(it,Tv.Muted)}
   else->(stateWord(game)?:"Not installed".takeIf{!game.installed})?.let{Chip(it,Tv.Muted)}
  }
  if(app.model.offline(game.hostId))Chip("Offline",Tv.Warn){Image(painterResource(R.drawable.ic_wifi_off),null,mark,colorFilter=ColorFilter.tint(Tv.Warn))}
 }
}

/**
 * The device a playing game shows on, for "Playing on <device>": the group's now-playing table ([live]) names it; from a
 * host without it, its roster does, and played on the host's own screen the host is that device. Null while none has said.
 */
internal fun playingDevice(live:String?,roster:Roster?,game:Game,hostName:String?):String? =
 live?:roster?.takeIf{it.running}?.screen?:hostName.takeIf{game.playedOnHost||roster?.running==true&&roster.local}

/** The game page's cover, [width] wide (220 dp on the game page); only the tile's decode unless [big]. */
@Composable
internal fun CoverBox(app:TvApp,title:Title,game:Game,width:Dp=GAME_COVER,modifier:Modifier=Modifier,big:Boolean=true){
 val density=LocalDensity.current
 val gamePx=with(density){GAME_COVER.roundToPx()}
 // The tile's cover, already decoded, until the larger one arrives: the header never opens on an empty box.
 // At rest on the Shelf the larger one is not decoded for every game focus passes.
 val cover=(if(big)rememberArt(app.art,game,ArtKind.COVER,gamePx,app.ui.post) else null)?:app.art.cached(game,ArtKind.COVER,coverPx(density))
 // A job shows on the cover as on the library tiles; the page has no separate progress.
 val job=app.model.coverJob(game)
 JobCoverArt(cover,title.name,game,job,CoverSizes.TV,
  modifier.size(width,width*1.5f).then(if(game.isPlaying)Modifier.playingRing(ArtCorner,app.ui.reduced) else Modifier)
   .clip(ArtShape).background(Tv.Surface))
}

/** The favorite heart, one of the buttons: an outline, filled and red when the title is a favorite. */
@Composable
private fun HeartButton(on:Boolean,onClick:()->Unit,modifier:Modifier){
 Box(modifier.size(44.dp).semantics{contentDescription=tr(if(on)"Remove favorite" else "Add favorite")}.tvFocus(onClick,radius=Tv.ControlRadius,grow=0.08f).clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Raised),Alignment.Center){
  Canvas(Modifier.size(20.dp)){
   val heart=heartPath(size.width)
   if(on)drawPath(heart,Tv.Favorite) else drawPath(heart,Tv.Foreground,style=Stroke(2f*size.width/24f,join=StrokeJoin.Round))
  }
 }
}
