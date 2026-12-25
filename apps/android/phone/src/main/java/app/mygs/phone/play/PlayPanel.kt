package app.mygs.phone.play

import android.app.Activity
import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.SystemClock
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.absoluteOffset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import app.mygs.core.panel.PlayContext
import app.mygs.core.panel.padChoice
import app.mygs.core.panel.layoutChoice
import app.mygs.core.panel.PlayRow
import app.mygs.core.panel.PlayTab
import app.mygs.core.panel.RestartWords
import app.mygs.ui.icon
import app.mygs.core.panel.pendingRestart
import app.mygs.core.panel.playRows
import app.mygs.core.panel.restartLater
import app.mygs.core.panel.restartPrompt
import app.mygs.core.panel.status
import app.mygs.core.panel.stepTab
import app.mygs.core.settings.RowSpec
import app.mygs.core.settings.SettingInfo
import app.mygs.core.stream.Level
import app.mygs.core.stream.PerfItem
import app.mygs.core.virtual.VirtualController
import app.mygs.phone.Closes
import app.mygs.phone.Confirm
import app.mygs.phone.EntryFocus
import app.mygs.phone.Motion
import app.mygs.phone.Phone
import app.mygs.phone.PhoneActivity
import app.mygs.phone.PhoneApp
import app.mygs.phone.RailTab
import app.mygs.phone.game.ControllerSheet
import app.mygs.phone.game.KEYBOARD_NOTE
import app.mygs.phone.game.UseDefaultsRow
import app.mygs.phone.game.playingTitle
import app.mygs.phone.game.playingGame
import app.mygs.phone.panelBack
import app.mygs.phone.sheetScroll
import app.mygs.phone.tryFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.BasicText
import app.mygs.ui.Cue
import app.mygs.ui.LinkRow
import app.mygs.ui.LocalRowFill
import app.mygs.ui.PageConfirmDialog
import app.mygs.ui.PlayingDisplayProbe
import app.mygs.ui.R
import app.mygs.ui.SettingIcon
import app.mygs.ui.SettingMenu
import app.mygs.ui.SettingMenuHost
import app.mygs.ui.SettingRow
import app.mygs.ui.SettingSection
import app.mygs.ui.SpecControl
import app.mygs.ui.clipboardText
import app.mygs.ui.levelColor
import app.mygs.ui.tap
import kotlin.math.roundToInt
import app.mygs.ui.AppDirection
import app.mygs.core.stream.Phase
import app.mygs.core.panel.Page
import app.mygs.core.panel.parsePage
import app.mygs.ui.LeftToRight

/** The panel's tabs ([PlayTab.order]): Controls first, then the TV's, Leave last at the bottom of the rail. */
enum class PanelPage(val tab:PlayTab){
 CONTROLS(PlayTab.CONTROLS),PICTURE(PlayTab.PICTURE),STREAM(PlayTab.STREAM),SOUND(PlayTab.SOUND),INFO(PlayTab.INFO),LEAVE(PlayTab.LEAVE);
 val label get()=tab.label
 val icon get()=tab.icon()
 companion object {
  /** The tab last open comes back at the next opening, except Leave: a stray press there must not close the game. */
  fun reopen(last:PanelPage)=last.takeIf{it!=LEAVE}?:CONTROLS
 }
}

/** The rows the open page of a tab shows: its main rows, or those of its Advanced page. */
fun pageRows(all:List<PlayRow>,advanced:Boolean)=all.filter{it.advanced==advanced}

/** The close prompt's lines under its title: the changed rows on one line, then the warning; null shows no prompt and the panel closes. */
fun restartLines(pending:List<PlayRow>)=pending.takeIf{it.isNotEmpty()}?.let{listOf(it.joinToString(" · "){r->r.title},RestartWords.WARNING)}

/** The Leave tab's two actions, each asked in place before it acts. */
enum class LeaveAsk(val question:String){RESTART("Restart the game?"),CLOSE("Close the game?")}

private val SHEET=380.dp
private val RAIL=60.dp
internal val PlayPanelBackground = MygsColors.Surface.copy(alpha = 0.85f)

private val PANEL_FLING_SPEED = 125.dp // dp per second

internal fun panelSnapsOpen(
 reveal: Float, width: Float, velocity: Float, flingSpeed: Float, edge: PanelEdge,
): Boolean {
 val openingVelocity = velocity * edge.openingDirection
 return when {
  openingVelocity >= flingSpeed -> true
  openingVelocity <= -flingSpeed -> false
  else -> reveal > width / 2
 }
}

@Composable
internal fun SlidingPlayPanel(app: PhoneApp, phone: PerfItem?, modifier: Modifier) {
 val player = app.player
 val page = remember { mutableStateOf(PanelPage.CONTROLS) }
 val preferences = (LocalContext.current as PhoneActivity).panelHandlePreferences
 var position by remember(preferences) { mutableStateOf(preferences.load()) }
 var handleDrag by remember { mutableStateOf<Offset?>(null) }
 BoxWithConstraints(modifier.clipToBounds()) {
  val edge = position.edge
  val outerSide = if (edge == PanelEdge.Left) WindowInsetsSides.Left else WindowInsetsSides.Right
  val contentCutout = WindowInsets.displayCutout.only(outerSide + WindowInsetsSides.Vertical)
  val density = LocalDensity.current
  val cutoutWidth = with(density) {
   (contentCutout.getLeft(this, LayoutDirection.Ltr) + contentCutout.getRight(this, LayoutDirection.Ltr)).toDp()
  }
  val sheetWidth = minOf(SHEET + cutoutWidth, (maxWidth - Phone.PanelHandleWidth).coerceAtLeast(0.dp))
  val sheetWidthPx = with(density) { sheetWidth.roundToPx() }
  val playWidth = constraints.maxWidth.toFloat()
  val playHeight = constraints.maxHeight.toFloat()
  val handleHeight = with(density) { Phone.PanelHandleHeight.roundToPx().toFloat() }
  val maxHandleLeft = (playWidth - with(density) { Phone.PanelHandleWidth.roundToPx() }).coerceAtLeast(0f)
  val openingDirection = edge.openingDirection
  val handleLeft = if (edge == PanelEdge.Left) 0f else maxHandleLeft
  val handleTop = position.top(playHeight, handleHeight)
  val flingSpeed = with(density) { PANEL_FLING_SPEED.toPx() }
  val open = player.menu
  val reduced = app.settings.reducedMotion
  val reveal = remember(sheetWidthPx) { Animatable(if (open) sheetWidthPx.toFloat() else 0f) }
  // Keep the unclamped drag so a reversal after overshooting still tracks the original touch.
  var dragReveal by remember(sheetWidthPx) { mutableStateOf<Float?>(null) }
  var startedOpen by remember(sheetWidthPx) { mutableStateOf<Boolean?>(null) }
  // A short drag may start and end before Compose observes the change to startedOpen.
  var settleRequests by remember { mutableStateOf(0) }
  fun revealedWidth() = (dragReveal ?: reveal.value).coerceIn(0f, sheetWidthPx.toFloat())
  fun revealedPixels() = revealedWidth().roundToInt()
  val sheetVisible by remember(reveal) { derivedStateOf { revealedPixels() > 0 } }

  LaunchedEffect(open, startedOpen, settleRequests, reduced, reveal) {
   if (startedOpen != null && open) return@LaunchedEffect
   startedOpen = null
   dragReveal?.let {
    reveal.snapTo(it.coerceIn(0f, sheetWidthPx.toFloat()))
    dragReveal = null
   }
   val target = if (open) sheetWidthPx.toFloat() else 0f
   // Read the actual menu state: a restart prompt can keep the panel open.
   if (reduced) reveal.snapTo(target)
   else reveal.animateTo(target, if (open) Motion.peer() else Motion.micro())
  }

  if (open || sheetVisible) {
   AppDirection {
    PlayPanel(app, phone, page, edge, sheetWidth, contentCutout, Modifier.absoluteOffset {
     IntOffset((revealedPixels() - sheetWidthPx) * openingDirection, 0)
    })
   }
  }
  PanelHandle(
   modifier = Modifier.align(AbsoluteAlignment.TopLeft).absoluteOffset {
    val movement = handleDrag
    val x = if (movement == null) handleLeft + revealedPixels() * openingDirection
    else (handleLeft + movement.x).coerceIn(0f, maxHandleLeft)
    val y = clampHandleTop(handleTop + (movement?.y ?: 0f), playHeight, handleHeight)
    IntOffset(x.roundToInt(), y.roundToInt())
   },
   edge = edge,
   open = open,
   sheetVisible = sheetVisible,
   onTap = { if (!player.menu) openPanel(app) },
   onDragStart = { dx ->
    val wasOpen = player.menu
    if (!wasOpen) openPanel(app)
    if (player.menu) {
     startedOpen = wasOpen
     dragReveal = revealedWidth() + dx * openingDirection
    }
   },
   onDrag = { dx -> if (startedOpen != null && player.menu) dragReveal = dragReveal?.plus(dx * openingDirection) },
   onDragEnd = { velocity ->
    val wasOpen = startedOpen
    if (wasOpen != null) {
     val keepOpen = velocity?.let {
      panelSnapsOpen(revealedWidth(), sheetWidthPx.toFloat(), it, flingSpeed, edge)
     } ?: wasOpen
     startedOpen = null
     settleRequests++
     if (!keepOpen && player.menu) {
      app.cue(Cue.BACK)
      player.closeMenu()
     }
    }
   },
   onReposition = { handleDrag = it },
   onRepositionEnd = { movement, releaseX ->
    if (!player.menu) {
     position = releasedHandlePosition(
      handleLeft + releaseX, handleTop + movement.y, playWidth, playHeight, handleHeight, edge,
     )
     preferences.save(position)
    }
   },
  )
 }
}

/**
 * The in-game panel: a slightly see-through sheet at the chosen edge over the stream, a rail of tab icons beside one column
 * of rows. A tap outside closes it, and B, Back and Guide ([PanelOpen]). While it is open the input gate is closed
 * ([PlaySession.panelOpen]); pad keys move its focus: D-pad or stick, A chooses, B goes back, LB/RB (and LT/RT) switch
 * tabs, round past the ends; the rail takes touches only. A choice row opens its list over the sheet on tap or A.
 * Each tab is one flat list of the overlay's shared rows (core/panel/PlaySettings.kt), with no title or heading; a tab
 * with advanced rows ends with Advanced, a page in the sheet that B leaves for its row. A close with a restart-class
 * change pending asks "Restart game to apply?" first. [page] keeps the last tab for the next opening, except Leave.
 * [phone] is the battery figure the play screen reads.
 */
@Composable
private fun PlayPanel(app:PhoneApp,phone:PerfItem?,page:MutableState<PanelPage>,edge:PanelEdge,sheetWidth:Dp,contentCutout:WindowInsets,sheetOffset:Modifier){
 val player=app.player;val s=app.settings
 val activity=LocalContext.current as Activity
 val sup=remember{PlayingDisplayProbe.support(activity,phone=true)}
 val hz=remember{PlayingDisplayProbe.refreshRates(activity)}
 val link=remember{linkOf(activity)}
 var tab by remember{mutableStateOf(PanelPage.reopen(page.value))}
 /** The tab's Advanced page is open; [toAdvancedRow]: Back left it, so focus goes to the Advanced row. */
 var advanced by remember{mutableStateOf(false)}
 var toAdvancedRow by remember{mutableStateOf(false)}
 /** The controller sheet is open (the Controller row); every other choice opens its list in [menu]. */
 var controllers by remember{mutableStateOf(false)}
 val menu=remember{SettingMenu()}
 var sure by remember{mutableStateOf<LeaveAsk?>(null)}
 val keyboard=LocalInputModeManager.current.inputMode==InputMode.Keyboard
 val pad=keyboard||player.panelByPad
 val rows=remember{FocusRequester()}
 val controllerRow=remember{FocusRequester()}
 val advancedRow=remember{FocusRequester()}
 val scroll=rememberScrollState()
 /** The tab switched while focus was in its rows: it goes to the new tab's first row, the rows leaving having dropped it. */
 var stepped by remember{mutableStateOf(false)}
 val held=remember{booleanArrayOf(false)}
 fun show(t:PanelPage){if(t==tab)return;app.cue(Cue.PAGE);menu.close(false);controllers=false;sure=null;stepped=held[0];advanced=false;toAdvancedRow=false;tab=t;page.value=t}
 fun advancedPage(open:Boolean){stepped=held[0];advanced=open;toAdvancedRow=!open}
 /** Closes what is open in the panel (a list, the controller sheet, a Leave question, the Advanced page) and returns true, else false. */
 fun inner():Boolean {
  when(panelBack(menu.open!=null,controllers,sure!=null,advanced)){
   Closes.LIST->menu.close(pad)
   Closes.CONTROLLERS->controllers=false
   Closes.QUESTION->sure=null
   Closes.ADVANCED->advancedPage(false)
   else->return false
  }
  app.cue(Cue.BACK);return true
 }
 fun back(){if(!inner()){app.cue(Cue.BACK);player.closeMenu()}}
 // The phone's Back closes an open list before the panel.
 DisposableEffect(Unit){
  val hook={inner()}
  player.panelBack=hook
  onDispose{if(player.panelBack===hook)player.panelBack={false}}
 }
 // Closing (the sheet still slides out) closes its list with no focus to give back.
 LaunchedEffect(player.menu){if(!player.menu)menu.close(false)}
 // The controller sheet closing puts the focus back on its row.
 val wasOpen=remember{booleanArrayOf(false)}
 LaunchedEffect(controllers){if(wasOpen[0]&&!controllers&&pad)runCatching{controllerRow.requestFocus()};wasOpen[0]=controllers}
 // A page starts at its top; opened with a controller, focus goes to its first row once the rows are drawn, or back to Advanced.
 LaunchedEffect(tab,advanced){scroll.scrollTo(0)}
 EntryFocus(sheet=true,key=tab to advanced,always=pad||stepped){(if(toAdvancedRow)advancedRow else rows).tryFocus()}

 // The shared rows: a game's own values over the playing game's view, the rest over Settings (FEATURES.md 13b).
 val title=app.playingTitle()
 // The host's page says whether Resolution changes live; only its display part is used here, so no other row changes.
 val playing=(player.phase as? Phase.Playing)?.game
 var hostPage by remember(playing?.hostId,playing?.id){mutableStateOf<Page?>(null)}
 LaunchedEffect(player.menu,playing?.hostId,playing?.id){
  if(player.menu&&playing!=null)kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO){
   app.hostValues.readControllerType(playing)
   app.hostValues.readLayouts(playing)
   app.model.feature(playing.hostId,"GET","/mygs/v1/games/${playing.id}/page")
    ?.takeIf{it.status==200}?.let{runCatching{parsePage(it.body.toString(Charsets.UTF_8))}.getOrNull()}
  }?.let{hostPage=it.copy(standard=it.standard.filterKeys{k->k.startsWith("display.")})}
 }
 val c=PlayContext(player,s,sup,app.playSettings,phone=true,hz=hz,page=hostPage,keyboard={player.openKeyboard()},paste={clipboardText(activity)?.let(player::pasteAsTyping)},microphone={if(it)app.askMicrophone()},pad=app.hostValues.padChoice(playing),layout=app.hostValues.layoutChoice(playing))
 val all=playRows(tab.tab,c)
 val pending=pendingRestart(c)
 // A close with a restart-class change pending keeps the panel open on the prompt ([app.mygs.core.stream.StreamPlayer.closeMenu]).
 var prompt by remember{mutableStateOf<List<String>?>(null)}
 val now by rememberUpdatedState(c)
 DisposableEffect(player){player.restartAsk={restartLines(restartPrompt(now))?.also{prompt=it}!=null};onDispose{player.restartAsk=null}}
 LaunchedEffect(player.menu){if(!player.menu)prompt=null}

 Box(Modifier.fillMaxSize().tap(Cue.BACK){player.closeMenu()}.onPreviewKeyEvent{e->
  val down=e.type==KeyEventType.KeyDown
  when(e.key){
   Key.DirectionUp,Key.DirectionDown,Key.DirectionLeft,Key.DirectionRight->{if(down)app.lastMoveAt=SystemClock.uptimeMillis();false}
   // Consumed whole, so Android does not also send B as the system Back key.
   Key.ButtonB->{if(!down)back();true}
   Key.ButtonL1,Key.ButtonL2,Key.ButtonR1,Key.ButtonR2->{
    if(down&&menu.open==null&&!controllers&&e.nativeKeyEvent.repeatCount==0)show(stepTab(PanelPage.entries,tab,if(e.key==Key.ButtonL1||e.key==Key.ButtonL2)-1 else 1))
    true
   }
   else->false
  }
 }){
  val alignment = if (edge == PanelEdge.Left) AbsoluteAlignment.CenterLeft else AbsoluteAlignment.CenterRight
  val rowDirection = if (edge == PanelEdge.Left) LayoutDirection.Rtl else LayoutDirection.Ltr
  CompositionLocalProvider(LocalLayoutDirection provides rowDirection) {
   Row(Modifier.align(alignment).then(sheetOffset).fillMaxHeight().width(sheetWidth).clip(edge.innerCorners(Phone.CardRadius))
   .background(PlayPanelBackground).pointerInput(Unit){detectTapGestures{}}.windowInsetsPadding(contentCutout)
   .focusProperties{onExit={cancelFocusChange()}}.focusGroup()){
   // A choice row's list draws over the rows and stays inside the sheet.
   AppDirection{SettingMenuHost(Modifier.weight(1f).fillMaxHeight(),menu){
    CompositionLocalProvider(LocalRowFill provides MygsColors.Raised.copy(alpha=0.8f)){
     // Up on the first row and Down on the last scroll the rest into view: the Info facts below the bar's rows.
     Column(Modifier.fillMaxSize().padding(8.dp).focusRequester(rows).onFocusChanged{held[0]=it.hasFocus;if(it.hasFocus)stepped=false}.focusGroup().sheetScroll(scroll).padding(12.dp),verticalArrangement=Arrangement.spacedBy(4.dp)){
      if(tab==PanelPage.LEAVE)LeaveRows(app,sure,pad){sure=it}
      if(advanced)SettingSection("Advanced")
      // Controls starts with the phone's own rows: the on-screen controller, the playing controller, vibration, the gyro.
      if(tab==PanelPage.CONTROLS)controlsRows(app){controllers=true}.forEach{r->key(r.key){
       SpecControl(r,if(r.key==CONTROLLER_ROW)Modifier.focusRequester(controllerRow) else Modifier)
      }}
      pageRows(all,advanced).forEach{row->key(row.key){
       SpecControl(row.spec)
       row.status(c,pending)?.let{BasicText(it,style=Phone.Hint,modifier=Modifier.padding(start=12.dp),maxLines=2)}
      }}
      if(!advanced){
       if(tab==PanelPage.CONTROLS)player.session.virtual?.takeIf{it.hasKeyboardOrMouse()&&!player.input.allowed.keyboard}?.let{
        BasicText(KEYBOARD_NOTE,style=Phone.Hint.copy(color=MygsColors.Warn),modifier=Modifier.padding(start=8.dp,top=4.dp))
       }
       // What the player knows of this stream, one line each, then this phone's battery; nothing here takes focus.
       if(tab==PanelPage.INFO)(player.info(link)+listOfNotNull(phone?.copy(label="Battery"))).forEach{f->key(f.label){
        LinkRow(f.label,f.value,ink=if(f.level==Level.OK)null else levelColor(f.level))
       }}
       if(all.any{it.advanced})SpecControl(RowSpec.Link("overlay:advanced",SettingInfo("Advanced",""),"",open={advancedPage(true)}),Modifier.focusRequester(advancedRow))
       // Use defaults costs no heading: the last row of a tab that holds this game's own values, only while it has some.
       if(title!=null&&all.any{it.game})UseDefaultsRow(app.games.custom(title)){val copy=app.playingGame();app.hostValues.reset(title,copy);app.playSettings=app.games.forGame(title,copy)}
      }
     }
    }
   }}
   // The rail, as the TV overlay's: icon and name, Leave last at the bottom; touch only.
   LeftToRight{Column(Modifier.width(RAIL).fillMaxHeight().background(MygsColors.Scrim.copy(alpha=0.2f)).padding(6.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
    PanelPage.entries.forEach{p->
     if(p==PanelPage.LEAVE)Spacer(Modifier.weight(1f))
     RailTab(p.icon,p.label,p==tab,named=true){show(p)}
    }
   }}
  }}
  // The controller list over the sheet: the game page's, with the stream's keyboard rule.
  if(controllers)player.session.virtual?.let{vc:VirtualController->
   ControllerSheet(app,vc,player.input.allowed.keyboard,playing=true,close={controllers=false}){controllers=false;if(it.id!=vc.id)pickController(app,it)}
  }
 }
 // Restart can lose progress: focus opens on Later, and B is Later.
 prompt?.takeIf{player.menu}?.let{lines->
  PageConfirmDialog(RestartWords.TITLE,RestartWords.RESTART,danger=true,dismiss={prompt=null;restartLater(c);player.closeMenu()},
   dismissLabel=RestartWords.LATER,detail=lines){prompt=null;player.restartGame()}
 }
}

/** This phone's network for Info, as the TV's: Wi-Fi or Ethernet, nothing on mobile data. */
private fun linkOf(ctx:Context)=runCatching{ctx.getSystemService(ConnectivityManager::class.java)?.let{it.getNetworkCapabilities(it.activeNetwork)}}.getOrNull()?.let{
 when{it.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)->"Wi-Fi";it.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)->"Ethernet";else->null}
}

/** A Leave action; one that ends the game is in Danger with the log-out mark, as on the TV. */
@Composable
private fun LeaveRow(label:String,modifier:Modifier,danger:Boolean=true,onClick:()->Unit)=
 SettingRow(label,modifier,onClick=onClick,cue=Cue.CONFIRM,ink=if(danger)MygsColors.Danger else null){if(danger)SettingIcon(R.drawable.ic_log_out,18.dp,MygsColors.Danger)}

/**
 * Restart game (while this phone may restart it) above Close game, each confirmed in place: the first press asks and
 * focus moves to Cancel ([Confirm.CLOSE_GAME]), so a second stray A does not end the game; B cancels too. A phone that
 * only watches has Leave, which acts at once.
 */
@Composable
private fun LeaveRows(app:PhoneApp,sure:LeaveAsk?,pad:Boolean,set:(LeaveAsk?)->Unit){
 val player=app.player
 val restart=remember{FocusRequester()};val close=remember{FocusRequester()};val cancel=remember{FocusRequester()}
 val asked=remember{arrayOfNulls<LeaveAsk>(1)}
 LaunchedEffect(sure){
  if(sure!=null)asked[0]=sure
  if(pad){withFrameNanos{};(when{sure!=null&&!Confirm.CLOSE_GAME.onAction->cancel;(sure?:asked[0])==LeaveAsk.CLOSE||!player.canRestart->close;else->restart}).tryFocus()}
 }
 // The sheet may still be on screen while it closes: a press then must not restart or close the game.
 @Composable fun ask(a:LeaveAsk,label:String,req:FocusRequester,act:()->Unit){
  if(sure==a)SettingSection(a.question)
  LeaveRow(label,Modifier.focusRequester(req),danger=a==LeaveAsk.CLOSE){if(player.menu){if(sure==a)act() else set(a)}}
  if(sure==a)LinkRow("Cancel","",Modifier.focusRequester(cancel)){set(null)}
 }
 if(player.canRestart)ask(LeaveAsk.RESTART,RestartWords.RESTART_GAME,restart,player::restartGame)
 if(player.canClose)ask(LeaveAsk.CLOSE,"Close game",close,player::closeGame)
 else LeaveRow("Leave",Modifier.focusRequester(close)){if(player.menu)player.closeGame()}
}
