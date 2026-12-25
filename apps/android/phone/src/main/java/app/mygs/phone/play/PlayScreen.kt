package app.mygs.phone.play

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.windowInsetsPadding
import app.mygs.ui.saysStep
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.clip
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.unit.dp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.offset
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.pointer.pointerInteropFilter
import androidx.compose.ui.unit.IntOffset
import kotlin.math.roundToInt
import app.mygs.core.stream.BarPosition
import app.mygs.core.stream.PerfItem
import app.mygs.core.stream.Phase
import app.mygs.core.stream.lossPct
import app.mygs.core.stream.perfItems
import app.mygs.core.stream.phoneItem
import app.mygs.core.stream.quality
import app.mygs.core.stream.Quality
import app.mygs.core.stream.QualityHold
import app.mygs.ui.StatsRow
import androidx.compose.foundation.layout.PaddingValues
import android.os.SystemClock
import app.mygs.ui.alignment
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import kotlinx.coroutines.delay
import app.mygs.phone.Phone
import app.mygs.phone.Motion
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import app.mygs.phone.PhoneApp
import app.mygs.phone.game.TakeOverDialog
import app.mygs.phone.game.LauncherDialog
import app.mygs.ui.MygsColors
import app.mygs.ui.Cue
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import app.mygs.phone.library.GameTitle
import app.mygs.ui.PlayingDisplayProbe
import app.mygs.receiver.AudioEffects
import app.mygs.ui.VsyncTicks
import app.mygs.receiver.PointerCapture
import app.mygs.ui.LeftToRight
import app.mygs.ui.StreamCover
import app.mygs.ui.rememberShownSteps
import app.mygs.ui.AppDirection
import app.mygs.ui.LaunchStepBar
import app.mygs.ui.Spinner
import app.mygs.ui.TextEntry
import app.mygs.ui.StreamStatsOverlay
import app.mygs.core.stream.StreamPlayer
import app.mygs.core.stream.ResolutionStatus
import app.mygs.phone.game.ChoiceSheet
import app.mygs.phone.game.SheetChoice
import app.mygs.ui.ChoiceKind

/**
 * The stream, clear of the notch, sized by Settings' picture fit, with the performance bar (the TV's figures and the
 * phone's battery), the connection chip and the play panel's edge handle. Back opens and
 * closes the in-game panel ([PlayPanel]) while the game plays; while it starts, Back leaves the stream (the host keeps
 * the game for its grace period). The phone's Back key reaches [PhonePlayer.key] first; this handles a back gesture.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
fun PlayScreen(app:PhoneApp){
 val player=app.player
 BackHandler{
  if(player.phase !is Phase.Playing){app.cue(Cue.BACK);player.leave()}
  else if(!player.menu)openPanel(app)
  else if(!player.panelBack()){app.cue(Cue.BACK);player.closeMenu()}
 }
 // Back from the layout editor: the playing controller takes what was saved there.
 LaunchedEffect(Unit){player.session.refresh(app.virtuals.all())}
 val view=remember{arrayOfNulls<SurfaceView>(1)}
 val facts=player.facts
 // Ask the display for the stream's rate, so 60 fps plays on a 60 Hz cadence.
 val activity=LocalContext.current as Activity
 // The playing values: the panel edits them, so the refresh match, the decoder, the audio effects and Frame pacing follow at once.
 val match=app.playSettings
 LaunchedEffect(facts?.fps,facts?.fpsMillis,match.matchRefreshMode){
  val fps=facts?.fps?:return@LaunchedEffect
  PlayingDisplayProbe.matchRefresh(activity,view[0]?.holder?.surface,fps,match,facts?.fpsMillis)
 }
 DisposableEffect(Unit){onDispose{PlayingDisplayProbe.restoreRefresh(activity)}}
 AudioEffects.context=if(match.systemAudioEffects)activity.applicationContext else null
 VsyncTicks(match.framePacing!="off")
 // An attached mouse is locked to the stream while it plays; the panel gets the pointer back.
 val captured=player.phase is Phase.Playing&&!player.menu&&app.playSettings.captureMouse
 // Android ends the capture when the window loses focus: it is asked for again when focus returns.
 val focused=LocalWindowInfo.current.isWindowFocused
 LaunchedEffect(captured,focused){if(!captured||focused)view[0]?.let{PointerCapture.set(it,captured,player::motion)};if(!captured||!focused)player.input.touchpadLifted()}
 LeftToRight{BoxWithConstraints(Modifier.fillMaxSize().background(Color.Black).clipToBounds(),contentAlignment=Alignment.Center){
  val size=fit(constraints.maxWidth,constraints.maxHeight,facts?.width?:0,facts?.height?:0,pictureFitFor(app.playSettings.pictureFit,player.joined))
  val viewW=constraints.maxWidth;val viewH=constraints.maxHeight
  // Pinch zoom and pan of the picture, back to the fit when the picture or the view changes size.
  val zoom=remember(size,viewW,viewH){mutableStateOf(Zoom())}
  val z=zoom.value
  val m=size?.let{with(LocalDensity.current){Modifier.offset{IntOffset(z.x.roundToInt(),z.y.roundToInt())}.requiredSize((it.width*z.scale).toDp(),(it.height*z.scale).toDp())}}?:Modifier.fillMaxSize()
  AndroidView({ctx->SurfaceView(ctx).apply{
   view[0]=this
   holder.addCallback(object:SurfaceHolder.Callback{
    override fun surfaceCreated(h:SurfaceHolder){
     player.setSurface(h.surface);player.session.surface=true
     // Back from Home the view has a new layer: the stream's frame-rate vote goes to it again.
     player.facts?.let{f->PlayingDisplayProbe.matchRefresh(activity,h.surface,f.fps,app.playSettings,f.fpsMillis)}
    }
    override fun surfaceChanged(h:SurfaceHolder,f:Int,w:Int,ht:Int){}
    // The gate closes (neutral first) before the decoder lets go of the surface.
    override fun surfaceDestroyed(h:SurfaceHolder){player.session.surface=false;player.setSurface(null)}
   })
  }},m)
  // With the on-screen controller hidden the screen is the trackpad; beneath the handle and the panel, which take their own touches.
  if(player.phase is Phase.Playing&&!player.session.pip&&!player.session.showing){
   DisposableEffect(player,size,viewW,viewH){
    val input=player.input
    input.pointerMap={x,y,_,_->size?.let{pointAt(x,y,viewW,viewH,it,zoom.value)}}
    input.pinched={f,fx,fy,dx,dy->size?.let{zoom.value=zoom.value.pinched(f,fx,fy,dx,dy,it,viewW,viewH)}}
    onDispose{input.pinched={_,_,_,_,_->}}
   }
   // A finger's moves as they arrive, not once per frame, until it lifts.
   val root=LocalView.current
   Box(Modifier.matchParentSize().pointerInteropFilter{e->player.touch(e,viewW,viewH).also{if(it&&e.actionMasked==MotionEvent.ACTION_DOWN)root.requestUnbufferedDispatch(e)}})
  }
  // Until the first picture, as on the TV; the name, the steps and the status sit in the centre, clear of the cutout and the edges.
  val phase=player.phase
  val cover=(phase as? Phase.Starting)?.game?:(phase as? Phase.Asking)?.game?:(phase as? Phase.LauncherNeeded)?.game?:(phase as? Phase.Playing)?.game
  val coverTitle=(phase as? Phase.Starting)?.title?:(phase as? Phase.Asking)?.title?:(phase as? Phase.LauncherNeeded)?.title?:(phase as? Phase.Playing)?.title
  val coverPx=with(LocalDensity.current){maxOf(maxWidth,maxHeight).roundToPx()}
  AnimatedVisibility(phase is Phase.Starting||phase is Phase.Asking||phase is Phase.LauncherNeeded,Modifier.matchParentSize(),enter=fadeIn(Motion.micro()),exit=fadeOut(Motion.drill())){
   StreamCover(app.art,cover,coverPx,app.post){
    Column(Modifier.align(Alignment.Center).padding(horizontal=Phone.EdgeX),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(10.dp)){
     // A box of its own height: the steps under it stay where they are when the logo arrives.
     if(cover!=null&&coverTitle!=null)GameTitle(app,coverTitle,cover,Modifier.widthIn(max=320.dp).fillMaxWidth().height(72.dp),Alignment.BottomCenter,nameLate=true)
     (phase as? Phase.Starting)?.let{starting->
      val steps=starting.steps?.let{rememberShownSteps(it,app.settings.reducedMotion)}
      steps?.segments?.takeIf{it.isNotEmpty()}?.let{AppDirection{LaunchStepBar(it,app.settings.reducedMotion)}}
      Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)){
       Spinner(18.dp);BasicText(steps?.text?:starting.stage,Modifier.saysStep(starting.steps),style=Phone.Row.copy(color=MygsColors.Muted))
      }
     }
    }
   }
  }
  if(player.session.notSeated)BasicText("Controller not accepted by the host",Modifier.align(Alignment.TopCenter).padding(top=8.dp),style=Phone.Caption.copy(color=MygsColors.Warn))
  // A live change reattaches the stream, as on the TV.
  if(player.reconnecting)Row(Modifier.align(Alignment.Center).clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Scrim.copy(alpha=0.6f)).padding(horizontal=16.dp,vertical=10.dp),
   verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)){
   Spinner(16.dp);BasicText("Reconnecting",style=Phone.Row)
  }
  // A picture-in-picture window shows the game alone.
  if(player.phase is Phase.Playing&&!player.session.pip){
   TextEntry(player,(player::motion).takeIf{captured})
   Overlay(app)
   if(app.playSettings.statsOverlay)
    StreamStatsOverlay(player,Modifier.align(Alignment.TopStart).padding(start=8.dp,top=48.dp))
  }
 }}
 (player.phase as? Phase.Asking)?.let{TakeOverDialog(app,it,player::answer,player::watch)}
 (player.phase as? Phase.LauncherNeeded)?.let{LauncherDialog(app,it.game,it.launcher,player::answerLauncher)}
 player.resolutionQuestion?.let{ResolutionDialog(app,player,it)}
}

/** The game renders more than the stream, asked once: Yes follows the game, No and Back keep the size. */
@Composable
private fun ResolutionDialog(app:PhoneApp,player:StreamPlayer,status:ResolutionStatus){
 val (title,game)=(player.phase as? Phase.Playing)?.let{it.title to it.game}?:return
 ChoiceSheet(app,game,status.question(title.name)?:return,"",listOf(
  SheetChoice("✓","Yes","",ChoiceKind.PRIMARY){player.answerResolution(true)},
  SheetChoice("✕","No","",ChoiceKind.PLAIN){player.answerResolution(false)},
 ),dismiss={player.answerResolution(false)})
}

/** The in-game panel's one opening seam by touch (the edge handle and the back gesture). */
internal fun openPanel(app:PhoneApp){app.cue(Cue.CONFIRM);app.player.openPanel()}

/** Reads the figures itself, so the once-a-second change redraws the overlay alone. */
@Composable
private fun BoxScope.Overlay(app:PhoneApp){
 val player=app.player;val ctx=LocalContext.current
 var phone by remember{mutableStateOf<PerfItem?>(null)}
 // Once a second while playing: the chip always needs the receiver's counters; the host's figures and the battery only while the bar shows.
 val hold=remember{QualityHold()}
 var q by remember{mutableStateOf(Quality.GOOD)}
 // Not while the app is in the background: nothing shows there, and the game keeps running on the host.
 val shown=player.session.shown
 LaunchedEffect(shown){
  if(!shown)return@LaunchedEffect
  while(true){
   val bar=app.playSettings.stats||player.menu;player.sample(host=bar);if(bar)phone=battery(ctx)
   q=hold.feed(player.perf.let{quality(lossPct(it),it?.latencyMs)},SystemClock.elapsedRealtime())
   delay(1000)
  }
 }
 // The controller uses the editor's cutout-safe area. The panel and handle use the full play area.
 Box(Modifier.matchParentSize().windowInsetsPadding(WindowInsets.displayCutout)){PlayControls(app,q,phone)}
 SlidingPlayPanel(app, phone, Modifier.matchParentSize())
}

@Composable
private fun BoxScope.PlayControls(app:PhoneApp,q:Quality,phone:PerfItem?){
 val player=app.player
 OnScreenController(player)
 val pos=BarPosition.of(app.playSettings.barPosition)
 val top=pos==BarPosition.TOP_LEFT||pos==BarPosition.TOP_CENTRE||pos==BarPosition.TOP_RIGHT
 Column(Modifier.align(pos.alignment()).padding(8.dp),horizontalAlignment=when(pos){
  BarPosition.TOP_LEFT,BarPosition.BOTTOM_LEFT->Alignment.Start;BarPosition.TOP_RIGHT,BarPosition.BOTTOM_RIGHT->Alignment.End;else->Alignment.CenterHorizontally},
  verticalArrangement=Arrangement.spacedBy(4.dp)){
  if(!top)ConnectionChip(q)
  if(app.playSettings.stats)Bar(perfItems(player.facts,player.perf,player.hostStats)+listOfNotNull(phone))
  if(top)ConnectionChip(q)
 }
}

/** One slim line of coloured figures, as the TV's bar, in the phone's sizes. */
@Composable
private fun Bar(items:List<PerfItem>)=StatsRow(items,Phone.Hint,Phone.Hint,Phone.ControlRadius,PaddingValues(horizontal=8.dp,vertical=3.dp),8.dp,3.dp)

/** The sticky battery broadcast: charge as level of scale, temperature in tenths of a degree. */
private fun battery(ctx:Context):PerfItem? {
 val i=ctx.registerReceiver(null,IntentFilter(Intent.ACTION_BATTERY_CHANGED))?:return null
 val level=i.getIntExtra(BatteryManager.EXTRA_LEVEL,-1);val scale=i.getIntExtra(BatteryManager.EXTRA_SCALE,-1)
 val tenths=i.getIntExtra(BatteryManager.EXTRA_TEMPERATURE,Int.MIN_VALUE)
 return phoneItem(if(level>=0&&scale>0)level*100/scale else null,if(tenths==Int.MIN_VALUE)null else tenths/10.0)
}
