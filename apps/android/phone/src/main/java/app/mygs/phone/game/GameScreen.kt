package app.mygs.phone.game

import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import app.mygs.ui.tap
import app.mygs.phone.wholeWindow
import app.mygs.phone.rememberSoft
import app.mygs.phone.drawCover
import app.mygs.phone.BackButton
import app.mygs.phone.LocalUpright
import app.mygs.ui.ArtShape
import app.mygs.ui.tr
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.focus.focusProperties
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.core.art.ArtKind
import app.mygs.core.panel.PageTarget
import app.mygs.core.panel.aboutSections
import app.mygs.ui.rememberArt
import kotlinx.coroutines.launch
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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import app.mygs.core.library.*
import app.mygs.core.stream.Phase
import app.mygs.core.stream.endedNote
import app.mygs.core.stream.endedTone
import app.mygs.core.virtual.setGameDefault
import app.mygs.phone.Confirm
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.PhoneNav
import app.mygs.phone.library.GameTitle
import app.mygs.phone.EntryFocus
import app.mygs.phone.DialogButton
import app.mygs.phone.DialogFocus
import app.mygs.phone.dialogKeys
import app.mygs.phone.phoneFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.ChoiceKind
import app.mygs.ui.Cue
import kotlinx.coroutines.delay
import app.mygs.ui.GamePageSection
import app.mygs.ui.LocalPageAssets
import app.mygs.ui.PageHeroButton
import app.mygs.ui.R
import app.mygs.ui.heartPath
import app.mygs.ui.lockedForPage
import app.mygs.ui.rememberPageAssets
import app.mygs.phone.PhoneLook
import app.mygs.core.library.LauncherNeeded
import app.mygs.core.library.LAUNCHER_ADD
import app.mygs.core.library.LAUNCHER_OWN_COPY
import app.mygs.ui.TellOpened
import app.mygs.phone.rememberPageCover
import app.mygs.ui.Spinner
import app.mygs.phone.questions.GameQuestion
import app.mygs.core.virtual.VirtualController

/** The host's missing-launcher question: [answer] gets add or own_copy, null for Not now. */
@Composable
internal fun LauncherDialog(app:PhoneApp,game:Game,q:LauncherNeeded,answer:(String?)->Unit){
 ChoiceSheet(app,game,q.question,"",listOf(
  SheetChoice("↓","Install add-on","",ChoiceKind.PRIMARY){answer(LAUNCHER_ADD)},
 )+listOfNotNull(
  if(q.ownCopy)SheetChoice("▶","Use the game's own copy","",ChoiceKind.PLAIN){answer(LAUNCHER_OWN_COPY)} else null,
  SheetChoice("←","Not now","",ChoiceKind.PLAIN){answer(null)},
 )){answer(null)}
}

@Composable
internal fun TakeOverDialog(app:PhoneApp,prompt:Phase.Asking,answer:(Boolean)->Unit,watch:()->Unit={}){
 val waiting=prompt.waiting
 val title=if(waiting)"${prompt.runningGame} is still running" else "${prompt.runningGame} is playing on ${prompt.device}"
 val from=if(waiting)"Close it to start ${prompt.game.name}" else "Moves from ${prompt.device} to this phone"
 ChoiceSheet(app,prompt.game,title,from,listOf(
  if(waiting)SheetChoice("✕",prompt.confirmLabel,"${prompt.runningGame} closes. Unsaved progress may be lost.",ChoiceKind.DANGER){answer(true)}
  else SheetChoice("⇄",prompt.confirmLabel,"Keeps playing where you are. ${prompt.device}'s stream stops.",ChoiceKind.PRIMARY){answer(true)},
 )+listOfNotNull(
  if(prompt.canWatch)SheetChoice("◉",prompt.watchLabel,if(prompt.joinable)"${prompt.device} keeps playing. You join beside it." else "${prompt.device} keeps playing. No controls here.",ChoiceKind.PLAIN){watch()} else null,
  SheetChoice("←","Not now","Nothing changes.",ChoiceKind.PLAIN){answer(false)},
 ),safe=waiting&&!Confirm.TAKE_OVER.onAction){answer(false)}
}

/**
 * The game page on a phone: the game's
 * background art fills the first screen, the logo, a short facts line and the buttons (Play, Resume
 * or Download, Variants, the host's hero button, More, the heart and the default controller) sit
 * at its bottom left. Scrolling down shows About (cover, description, facts), then the page's own
 * sections. More, Variants and the controller list open as right-side sheets; Back and B close a
 * sheet before the page.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun GameScreen(app:PhoneApp,key:String){
 val model=app.model;val nav=app.nav
 // The ids of the copies this page has shown: it stays with them when the copy in its key leaves.
 val seen=remember(key){HashSet<String>()}
 val title=titleFor(model.titles,key,seen)?:return Gone(app)
 title.copies.mapTo(seen){it.id}
 val game=title.best(model.playFirst,model::online)
 val host=model.host(game.hostId)?.name
 val online=model.online(game.hostId)
 TellOpened(model,key,game,{app.player.active})
 val panel = remember(key) { gamePanelData(app) }
 val target = PageTarget.game(game.hostId, game.id)
 val page = panel.pageFor(target)
 val parts = gamePageParts(page)
 val lock = if (!online) "${host?:"The host"} is offline" else null
 val install=remember(key){InstallTracker()}
 val download=remember(key){DownloadPrompt(install)}
 fun downloadJob(copy:Game)=jobFor(copy,model.jobs(copy.hostId))
 val targets=downloadTargets(null,listOf(game),model::online).targets.filterNot{importLeft(downloadJob(it))}
 val downloadJobs=targets.map(::downloadJob)
 val stopped=downloadJobs.firstOrNull{stoppedWord(it)!=null}
 // A stream of this game that just ended says why, once.
 var note by remember(key){mutableStateOf(app.player.phase.endedNote(key))}
 // A refusal can end the stream before this page ever left (the host answers within a frame): the note follows the phase.
 val ended=app.player.phase.endedNote(key)
 LaunchedEffect(ended){
  if(ended!=null){
   note=ended
   (app.player.phase as? Phase.Ended)?.let{model.refreshHost(it.game.hostId)}
  }
 }
 DisposableEffect(key){onDispose{panel.close();app.player.acknowledge()}}
 // Read from the store, not kept: each visit and each choice reads it again, so a deleted or renamed controller does not stay.
 var picked by remember(key){mutableStateOf(0)}
 val controller=remember(key,picked,title.copies){defaultController(app,title,game.source)}
 val sheet=nav.gameSheet
 val jobs = model.jobs(game.hostId)
 LaunchedEffect(target, online, sheet, game.running, jobs.map { it.id to it.state }) { panel.load(target, online) }
 // This game's own values for this phone, read from the copy's host while its page is open.
 LaunchedEffect(title.key, game.hostId, game.id, online) { if (online) app.hostValues.refreshLater(title, game) }
 val selected=download.selected
 val selectedJob=selected?.let(::downloadJob)
 LaunchedEffect(selectedJob?.id,selectedJob?.state){install.job(selectedJob?.state)}
 fun startDownload(copy:Game,launcher:String?=null){
  if(!install.start())return
  model.install(copy,launcher,install::asked){ok->
   note=installNote(ok,model.host(copy.hostId)?.name,install=false,code=model.installRefusal)
   if(!ok){install.failed();app.cue(Cue.ERROR)}
  }
 }
 fun launch(action: String) {
  val copy = model.views.firstOrNull { it.host.id == target.hostId }?.games?.firstOrNull { it.id == target.id }
  if (copy != null && !copy.running && model.online(copy.hostId)) app.play(title, copy, action)
 }

 // Controller focus: the main action on entry (More when nothing can play: a Back button never takes focus), and
 // back on the button that opened a sheet when it closes.
 val main=remember{FocusRequester()}
 val openers=remember{mapOf(PhoneNav.VARIANTS to FocusRequester(),PhoneNav.PANEL to FocusRequester(),PhoneNav.CONTROLLER to FocusRequester())}
 val action=phoneMainAction(game,online,targets)
 LaunchedEffect(action){if(action!=MainAction.INSTALL)download.dismiss()}
 // A running game shows where it plays and who plays it (the host's controller roster).
 // Only while the app is in front: an effect alone goes on in the background.
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 LaunchedEffect(game.hostId,game.isPlaying){if(game.isPlaying)lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){while(true){app.pollRoster(game.hostId);delay(3000)}}}
 val roster=if(game.isPlaying)app.rosters[game.hostId] else null
 // Where it plays: the group's now-playing table, or the roster from a host before it.
 val screenName=game.now?.device?:roster?.screen
 val elsewhere=game.now?.let{!it.yours}?:(screenName!=null&&roster?.screenYours!=true)
 var prompt by remember(target,game.running){mutableStateOf<String?>(null)}
 // An offline host that can be woken shows Wake as the main action.
 val wake=targets.isEmpty()&&model.offline(game.hostId)&&model.canWake(game.hostId)
 EntryFocus(if(action==MainAction.BACK&&!wake)openers.getValue(PhoneNav.PANEL) else main,key=key)
 val keyboard=LocalInputModeManager.current.inputMode==InputMode.Keyboard
 val last=remember{arrayOfNulls<String>(1)}
 LaunchedEffect(sheet){val was=last[0];last[0]=sheet;if(was!=null&&sheet==null&&keyboard)runCatching{openers.getValue(was).requestFocus()}}

 // An old refusal goes once the game starts again.
 LaunchedEffect(app.player.phase){val p=app.player.phase;if(p is Phase.Starting||p is Phase.Playing)note=null}
 val sections = parts.about + parts.banners
 val assets = page?.let {
  rememberPageAssets(app.art, game.hostId, it, listOfNotNull(parts.hero?.first) + sections, jobs, app.post)
 }
 val scroll=rememberScrollState()
 val scope=rememberCoroutineScope()
 val upright=LocalUpright.current
 // Upright the page's picture is the cover, and the cover has the game's logo: it is not drawn twice.
 val cover=if(upright)rememberPageCover(app,game) else null
 val soft=if(upright)rememberSoft(cover?.image?:app.backdropImage) else null
 // Y opens More.
 Box(Modifier.fillMaxSize().onPreviewKeyEvent{
  if(it.key!=Key.ButtonY||sheet!=null)false else {if(it.type==KeyEventType.KeyUp){app.cue(Cue.CONFIRM);nav.gameSheet=PhoneNav.PANEL};true}
 }){
  CompositionLocalProvider(LocalPageAssets provides assets) {
  BoxWithConstraints(Modifier.fillMaxSize()){
  val screen=maxHeight
  // Upright the picture fills the page; as the rest comes up, it goes soft behind it.
  if(soft!=null)androidx.compose.foundation.Canvas(Modifier.wholeWindow()){val k=(scroll.value/(size.height*SOFT_BY)).coerceIn(0f,1f);if(k>0f)drawCover(soft,k)}
  val edge=if(upright)4.dp else 12.dp
  Column(Modifier.fillMaxSize().verticalScroll(scroll)){
   // The first screen: the art shows above, the game and its buttons sit low at the left. What does not fit (the seats, a second line of buttons) goes on below it.
   Column(Modifier.fillMaxWidth().heightIn(min=screen).padding(horizontal=edge,vertical=if(upright)8.dp else 20.dp),verticalArrangement=Arrangement.spacedBy(8.dp,Alignment.Bottom)){
    if(cover!=null&&(cover.image!=null||cover.waiting))Spacer(Modifier.height(1.dp).semantics{contentDescription=title.name}.onGloballyPositioned{if(scroll.value==0)app.pageWords=it.positionInRoot().y})
    else GameTitle(app,title,game,Modifier.widthIn(max=if(upright)300.dp else 420.dp).fillMaxWidth().height(if(upright)110.dp else 96.dp),if(upright)Alignment.BottomStart else Alignment.CenterStart)
    if(game.isPlaying)PlayingPill(screenName?.let{"Playing on $it"}?:"Playing")
    Row(Modifier.widthIn(max=640.dp),verticalAlignment=Alignment.CenterVertically){
     (stopped?.let(::stoppedLine)?:titleLine(game,host,online))?.takeIf{!game.isPlaying}?.let{BasicText("$it  ·  ",style=Phone.Caption.copy(color=MygsColors.Warn),maxLines=1)}
     BasicText(listOfNotNull(sourceName(game.source),host,factsLine(game.facts).takeIf{it.isNotEmpty()}).joinToString("  ·  "),style=Phone.Caption,maxLines=if(upright)2 else 1,overflow=TextOverflow.Ellipsis)
    }
    playLine(game)?.let{BasicText(it,style=Phone.Caption,maxLines=1)}
    if(game.facts.reason.isNotEmpty())BasicText(game.facts.reason,style=Phone.Caption.copy(color=MygsColors.Warn),maxLines=2)
    // A failed uninstall says why in one plain line; Maintenance keeps Uninstall.
    if(uninstalling(game,jobFor(game,jobs),model.uninstallAsked(game)))Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
     Spinner(12.dp,MygsColors.Muted)
     BasicText("Uninstalling",style=Phone.Caption,maxLines=1)
    }
    uninstallFailure(jobFor(game,jobs))?.let{BasicText(it,style=Phone.Caption.copy(color=MygsColors.Warn),maxLines=2)}
    note?.let{BasicText(it,style=if(it==app.player.phase.endedNote(key))Phone.Caption.copy(color=MygsColors.forTone(app.player.phase.endedTone(key))) else Phone.Caption,maxLines=2)}
    if(!online)model.wakeStatus[game.hostId]?.let{BasicText(it,style=Phone.Caption,maxLines=2)}
    app.asks.about(game.hostId,game.id)?.let{GameQuestion(app,it)}
    Spacer(Modifier.height(4.dp))
    val m=Modifier.focusRequester(main)
    /** The page's one main button, [wide] as its row upright. */
    @Composable fun Main(wide:Modifier=Modifier){
     val at=m.then(wide)
     if(wake)PageButton("Wake",at,primary=true){model.wakeHost(game.hostId)}
     else when(action){
      MainAction.RESUME->PageButton(if(elsewhere)"Play here" else "Resume",at,primary=true){note=null;app.play(title,game)}
      MainAction.PLAY->PageButton(playWord(game),at,primary=true,busy=app.asks.starting(game.hostId,game.id)){note=null;app.play(title,game)}
      MainAction.INSTALL->if(stopped!=null)PageButton(stoppedWord(stopped)!!,at,primary=true){panel.job(target,"resume",stopped)}
       else PageButton(download.buttonLabel(downloadJobs),at,primary=true,busy=download.buttonStep(downloadJobs)!=null){download.ask(downloadJobs)}
      // Upright, Back is at the page's top.
      MainAction.BACK->if(!upright)PageButton("Back",Modifier.focusProperties{canFocus=false},cue=Cue.BACK){app.back()}
     }
    }
    @Composable fun Closing(){if(canCloseGame(game))PageButton("Close game",Modifier,danger=true){prompt="close"}}
    @Composable fun Hero()=parts.hero?.let{(section,item)->
     key(target,section.id,item.id){PageHeroButton(item.lockedForPage(lock),Modifier){panel.press(target,section.id,item.id,::launch)}}
    }
    @Composable fun Favorite()=Heart(title.favorite){model.mark(title,favorite=!title.favorite){who->note="$who could not save it";app.cue(Cue.ERROR)}}
    // Back up to the buttons from further down shows the whole first screen again.
    val up=Modifier.onFocusChanged{if(it.hasFocus)scope.launch{scroll.animateScrollTo(0)}}
    if(upright)Column(up,verticalArrangement=Arrangement.spacedBy(10.dp)){
     if(canCloseGame(game)||parts.hero!=null)FlowRow(horizontalArrangement=Arrangement.spacedBy(10.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){Closing();Hero()}
     Row(horizontalArrangement=Arrangement.spacedBy(10.dp),verticalAlignment=Alignment.CenterVertically){
      Main(Modifier.weight(1f))
      Favorite()
      RoundMore(Modifier.focusRequester(openers.getValue(PhoneNav.PANEL))){nav.gameSheet=PhoneNav.PANEL}
     }
     // There is more below: a tap brings it, as a swipe does. The arrow is mirrored in Arabic, so it turns the other way.
     val down=if(androidx.compose.ui.platform.LocalLayoutDirection.current==androidx.compose.ui.unit.LayoutDirection.Rtl)-90f else 90f
     Box(Modifier.fillMaxWidth().height(28.dp).focusProperties{canFocus=false}.semantics{contentDescription=tr("About")}.tap(null){scope.launch{scroll.animateScrollTo((scroll.maxValue).coerceAtMost(scroll.viewportSize*2/3))}},Alignment.Center){
      Image(painterResource(R.drawable.ic_chevron_right),null,Modifier.size(18.dp).graphicsLayer{rotationZ=down},colorFilter=ColorFilter.tint(MygsColors.Muted))
     }
    }
    else FlowRow(up,horizontalArrangement=Arrangement.spacedBy(10.dp),verticalArrangement=Arrangement.spacedBy(8.dp),itemVerticalAlignment=Alignment.CenterVertically){
     Main();Closing()
     if(title.copies.size>1)PageButton("Variants",Modifier.focusRequester(openers.getValue(PhoneNav.VARIANTS))){nav.gameSheet=PhoneNav.VARIANTS}
     Hero()
     PageButton("More",Modifier.focusRequester(openers.getValue(PhoneNav.PANEL))){nav.gameSheet=PhoneNav.PANEL}
     Favorite()
     ControllerButton(controller,Modifier.focusRequester(openers.getValue(PhoneNav.CONTROLLER))){nav.gameSheet=PhoneNav.CONTROLLER}
    }
    if(roster!=null&&roster.running){
     Spacer(Modifier.height(4.dp))
     BasicText("Now playing",style=Phone.ScreenTitle)
     PhoneSeats(roster,join={if(roster.joinable&&!roster.joined)app.join(game.hostId)},move={a,b->app.swapPlayers(game.hostId,a,b){it?.let{why->note=why;app.cue(Cue.ERROR)}}})
    }
   }
   // Scrolling down shows About, then the page's own sections.
   Column(Modifier.fillMaxWidth().padding(start=edge,end=edge,bottom=24.dp),verticalArrangement=Arrangement.spacedBy(10.dp)){
    if(upright){
     if(title.copies.size>1)PageLink(R.drawable.ic_library,"Variants","${title.copies.size} copies",Modifier.focusRequester(openers.getValue(PhoneNav.VARIANTS))){nav.gameSheet=PhoneNav.VARIANTS}
     PageLink(R.drawable.ic_gamepad_2,"Controller",controller.name,Modifier.focusRequester(openers.getValue(PhoneNav.CONTROLLER))){nav.gameSheet=PhoneNav.CONTROLLER}
    }
    About(app,title,game,host.orEmpty())
    if (page != null) sections.forEach { section ->
     key(target, section.id) { GamePageSection(section, page, target, panel, lock, game.running, ::launch) }
    }
   }
  }
 }
  if(upright)BackButton(Modifier.align(Alignment.TopStart).padding(top=4.dp)){app.back()}
  }
  val playing=screenName?:"another device"
  if(prompt=="close")ChoiceSheet(app,game,"Close ${game.name}?","Playing on $playing",listOf(
   SheetChoice("✕","Close game","$playing's stream ends. Unsaved progress may be lost.",ChoiceKind.DANGER){prompt=null;note="Closing ${game.name}";app.closeGame(game.hostId){why->note=why?:"${game.name} closed";if(why!=null)app.cue(Cue.ERROR)}},
   SheetChoice("←","Not now","The game keeps running.",ChoiceKind.PLAIN){prompt=null},
  ),safe=!Confirm.CLOSE_GAME.onAction){prompt=null}
  if(action==MainAction.INSTALL&&download.open){
   ChoiceSheet(app,game,downloadQuestion(host),"",listOf(
    SheetChoice("↓","Download","",ChoiceKind.PRIMARY){download.confirm(game,downloadJob(game)){startDownload(it)}},
    SheetChoice("←","Not now","",ChoiceKind.PLAIN,download::dismiss),
   ),dismiss=download::dismiss)
  }
  if(selected!=null)install.launcher?.let{q->LauncherDialog(app,selected,q){answer->
   install.asked(null)
   if(answer!=null)startDownload(selected,answer)
  }}
  // The host's launch question: answering starts the same copy again with the chosen action.
  (app.player.phase as? Phase.Ended)?.takeIf{it.title.key==key}?.let{e->e.question?.let{q->
   val on=model.host(e.game.hostId)?.name
   ChoiceSheet(app,e.game,q.title,q.lines(on?:"The host").joinToString("\n"),
    q.choices(on?:"this host").map{c->SheetChoice(c.mark,c.label,c.detail,ChoiceKind.PRIMARY){app.play(title,e.game,c.id)}}+
     SheetChoice("←","Cancel","",ChoiceKind.PLAIN){app.player.dismissQuestion()},safe=q.opensOnCancel){app.player.dismissQuestion()}
  }}
  when(sheet){
   PhoneNav.VARIANTS->VariantsSheet(app,title,game){model.rememberVariant(title,it);nav.gameSheet=null}
   PhoneNav.PANEL->GamePanelSheet(app, title, game, target, page, panel, ::launch)
   PhoneNav.CONTROLLER->ControllerSheet(app,controller){vc->
    if(setGameDefault(app.virtuals,title,vc.id))picked++ else app.cue(Cue.ERROR)
    nav.gameSheet=null
   }
  }
 }
}

/** How far the page moves, in window heights, until its picture is soft. */
private const val SOFT_BY=0.3f
/** What lies on the soft picture upright: it shows through. */
private val GLASS=Color.White.copy(alpha=0.09f)

/** More, upright: round, beside the heart. */
@Composable
private fun RoundMore(modifier:Modifier,onClick:()->Unit)=
 Box(modifier.size(Phone.RowHeight).semantics{contentDescription=tr("More")}.phoneFocus(onClick,radius=Phone.RowHeight/2,grow=0.08f).clip(CircleShape).background(MygsColors.Raised),Alignment.Center){
  Image(painterResource(R.drawable.ic_ellipsis),null,Modifier.size(20.dp),colorFilter=ColorFilter.tint(MygsColors.Foreground))
 }

/** A row upright that opens a page: what it is and how it stands now. */
@Composable
private fun PageLink(icon:Int,label:String,value:String,modifier:Modifier,onClick:()->Unit)=
 Row(modifier.fillMaxWidth().phoneFocus(onClick,grow=0.02f).clip(RoundedCornerShape(Phone.ControlRadius)).background(GLASS).height(48.dp).padding(horizontal=14.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
  Image(painterResource(icon),null,Modifier.size(18.dp),colorFilter=ColorFilter.tint(MygsColors.Foreground))
  BasicText(label,Modifier.weight(1f),style=Phone.Row,maxLines=1)
  BasicText(value,Modifier.widthIn(max=180.dp),style=Phone.Caption.copy(color=MygsColors.Foreground,fontWeight=FontWeight.SemiBold),maxLines=1,overflow=TextOverflow.Ellipsis)
  Image(painterResource(R.drawable.ic_chevron_right),null,Modifier.size(14.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))
 }

@Composable
private fun PageButton(label:String,modifier:Modifier,primary:Boolean=false,danger:Boolean=false,busy:Boolean=false,cue:Cue=Cue.CONFIRM,onClick:()->Unit){
 Box(modifier.phoneFocus(onClick,cue=cue,look=if(primary||danger)PhoneLook.GLOW else PhoneLook.FLAT).clip(RoundedCornerShape(Phone.ControlRadius)).background(if(danger)MygsColors.DangerFill else if(primary)MygsColors.Accent else MygsColors.Raised)
  .height(Phone.RowHeight).widthIn(min=if(primary)128.dp else 88.dp).padding(horizontal=14.dp),Alignment.Center){
  val ink=if(primary)MygsColors.OnAccent else MygsColors.Foreground
  Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
   if(busy)Spinner(16.dp,ink)
   BasicText(label,style=Phone.Row.copy(color=ink),maxLines=1,overflow=TextOverflow.Ellipsis)
  }
 }
}

/** The favorite heart: an outline, filled and red when the title is a favorite (every copy, on its host). */
@Composable
private fun Heart(on:Boolean,onClick:()->Unit){
 Box(Modifier.size(Phone.RowHeight).semantics{contentDescription=tr(if(on)"Remove favorite" else "Add favorite")}
  .phoneFocus(onClick,radius=Phone.RowHeight/2,grow=0.08f).clip(CircleShape).background(MygsColors.Raised),Alignment.Center){
  Canvas(Modifier.size(20.dp)){
   val heart=heartPath(size.width)
   if(on)drawPath(heart,MygsColors.Favorite) else drawPath(heart,MygsColors.Foreground,style=Stroke(2f*size.width/24f,join=StrokeJoin.Round))
  }
 }
}

/** The game's default virtual controller, the last of the buttons; a tap or A opens the list. */
@Composable
private fun ControllerButton(vc:VirtualController,modifier:Modifier,onClick:()->Unit){
 Row(modifier.phoneFocus(onClick).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).height(Phone.RowHeight)
  .widthIn(max=240.dp).padding(horizontal=12.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
  Image(painterResource(R.drawable.ic_gamepad_2),"Controller",Modifier.size(18.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))
  BasicText(vc.name,Modifier.weight(1f,fill=false),style=Phone.Row,maxLines=1,overflow=TextOverflow.Ellipsis)
  Image(painterResource(R.drawable.ic_chevron_right),null,Modifier.size(14.dp),colorFilter=ColorFilter.tint(MygsColors.Muted))
 }
}

/**
 * About, below the first screen (the TV's and the desktop's facts): the cover beside the description and the facts
 * in their sections. One card, focusable, so a controller scrolls down to it.
 */
@Composable
private fun About(app:PhoneApp,title:Title,game:Game,host:String){
 val px=with(LocalDensity.current){120.dp.roundToPx()}
 val cover=rememberArt(app.art,game,ArtKind.COVER,px,app.post)
 val upright=LocalUpright.current
 val sections=aboutSections(game.source,game.facts,host,game.installed)
 Column(Modifier.fillMaxWidth().phoneFocus(null,radius=Phone.CardRadius,grow=0.01f).clip(RoundedCornerShape(Phone.CardRadius))
  .background(if(upright)GLASS else MygsColors.Surface.copy(alpha=0.8f)).padding(16.dp),verticalArrangement=Arrangement.spacedBy(12.dp)){
  BasicText("About",style=Phone.ScreenTitle)
  Row(horizontalArrangement=Arrangement.spacedBy(20.dp)){
   // Upright the words need the width, and the picture is the page.
   if(!upright)Box(Modifier.size(120.dp,180.dp).clip(ArtShape).background(MygsColors.Raised)){
    if(cover!=null)Image(cover,title.name,Modifier.fillMaxSize(),contentScale=ContentScale.Crop,filterQuality=FilterQuality.Low)
   }
   Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(12.dp)){
    if(game.facts.description.isNotEmpty())BasicText(game.facts.description,style=Phone.Row.copy(lineHeight=Phone.Row.fontSize*1.45f),maxLines=12,overflow=TextOverflow.Ellipsis)
    // The sections side by side: Game, Installation; upright one under the other.
    FlowRow(horizontalArrangement=Arrangement.spacedBy(24.dp),verticalArrangement=Arrangement.spacedBy(12.dp),maxItemsInEachRow=if(upright)1 else 2){
     sections.forEach{(name,lines)->
      Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(4.dp)){
       BasicText(name,style=Phone.Caption.copy(color=MygsColors.Foreground,fontWeight=FontWeight.SemiBold))
       lines.forEach{(label,value)->
        Row(horizontalArrangement=Arrangement.spacedBy(8.dp)){
         BasicText(label,Modifier.width(96.dp),style=Phone.Caption,maxLines=1)
         BasicText(value,style=Phone.Caption.copy(color=MygsColors.Foreground),maxLines=2,overflow=TextOverflow.Ellipsis)
        }
       }
      }
     }
    }
   }
  }
 }
}

/** Every copy left the library: one line and the way back. */
@Composable
private fun Gone(app:PhoneApp){
 Column(Modifier.fillMaxSize(),verticalArrangement=Arrangement.Center,horizontalAlignment=Alignment.CenterHorizontally){
  BasicText("This game is no longer on your hosts",style=Phone.ScreenTitle)
  Spacer(Modifier.height(12.dp))
  val library=remember{FocusRequester()}
  EntryFocus(library)
  PageButton("Library",Modifier.focusRequester(library),cue=Cue.BACK){app.back()}
 }
}
