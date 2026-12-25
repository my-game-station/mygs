package app.mygs.receiver.tv

import android.app.Activity
import android.os.SystemClock
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import app.mygs.core.art.*
import app.mygs.core.stream.*
import app.mygs.ui.*
import app.mygs.ui.R
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.fillMaxWidth
import app.mygs.receiver.AudioEffects
import app.mygs.ui.VsyncTicks
import app.mygs.receiver.InputCapture
import app.mygs.receiver.PointerCapture
import app.mygs.ui.StreamStatsOverlay
import app.mygs.ui.TextEntry

/**
 * The stream, fullscreen. Nothing of the launcher stays composed while it shows. A cover with
 * the game's art covers the black surface until the first picture; the in-game overlay
 * ([PlayOverlay]) opens from a short press of the controller's Guide button (held, it goes to the game), the remote's Back, or Select + Start
 * held on the controller. Select + Y held opens the soft keyboard ([TvPlayer]).
 */
@Composable
fun PlayerScreen(app:TvApp){
 val player=app.player
 val phase=player.phase
 val prompt=phase as? Phase.Asking
 val needs=phase as? Phase.LauncherNeeded
 val game=(phase as? Phase.Starting)?.game?:prompt?.game?:needs?.game?:(phase as? Phase.Playing)?.game
 val title=(phase as? Phase.Starting)?.title?:prompt?.title?:needs?.title?:(phase as? Phase.Playing)?.title
 BackHandler{if(player.menu)player.closeMenu() else player.openMenu()}
 val surfaceView=remember{arrayOfNulls<SurfaceView>(1)}
 // Ask the display for the stream's rate, so 60 fps plays on a 60 Hz cadence.
 val facts=player.facts
 val activity=LocalContext.current as Activity
 val match=app.playSettings
 LaunchedEffect(facts?.fps,facts?.fpsMillis,match.matchRefreshMode){
  val fps=facts?.fps?:return@LaunchedEffect
  PlayingDisplayProbe.matchRefresh(activity,surfaceView[0]?.holder?.surface,fps,match,facts?.fpsMillis)
 }
 DisposableEffect(Unit){onDispose{PlayingDisplayProbe.restoreRefresh(activity)}}
 AudioEffects.context=if(match.systemAudioEffects)activity.applicationContext else null
 VsyncTicks(match.framePacing!="off")
 // Controller events as they arrive, not once per frame, while they go to the game; the launcher and the overlay take them batched.
 val root=LocalView.current.rootView
 val live=phase is Phase.Playing&&!player.menu
 DisposableEffect(live){InputCapture.unbuffered(root,live);onDispose{InputCapture.unbuffered(root,false)}}
 // An attached mouse is locked to the stream while it plays; the overlay gets the pointer back.
 val captured=phase is Phase.Playing&&!player.menu&&app.playSettings.captureMouse
 // Android ends the capture when the window loses focus: it is asked for again when focus returns.
 val focused=LocalWindowInfo.current.isWindowFocused
 LaunchedEffect(captured,focused){if(!captured||focused)surfaceView[0]?.let{PointerCapture.set(it,captured,player::motion)};if(!captured||!focused)player.input.touchpadLifted()}
 Box(Modifier.fillMaxSize().background(Color.Black)){
  AndroidView({ctx->SurfaceView(ctx).apply{
   surfaceView[0]=this
   holder.addCallback(object:SurfaceHolder.Callback{
    override fun surfaceCreated(h:SurfaceHolder)=player.setSurface(h.surface)
    override fun surfaceChanged(h:SurfaceHolder,f:Int,w:Int,ht:Int){}
    override fun surfaceDestroyed(h:SurfaceHolder)=player.setSurface(null)
   })
  }},joinedFit(player.joined,facts?.width?:0,facts?.height?:0))
  AnimatedVisibility(phase is Phase.Starting||prompt!=null||needs!=null,enter=fadeIn(Motion.micro()),exit=fadeOut(Motion.drill())){
   StreamCover(app.art,game,BACKDROP_PX,app.ui.post){
    Column(Modifier.align(Alignment.BottomStart).padding(horizontal=Tv.SafeX,vertical=Tv.SafeY*2)){
     // As large as on the game page, in a box of its own height: the steps under it stay where they are when the logo arrives.
     TitleArt(app,title?.copies?.firstOrNull{it.hasLogo}?:game,Modifier.height(144.dp).widthIn(max=380.dp).fillMaxWidth(),Alignment.BottomStart,nameLate=true)
     if(prompt==null&&needs==null){
      val host=(phase as? Phase.Starting)?.steps;val steps=host?.let{rememberShownSteps(it,app.ui.reduced)}
      steps?.segments?.takeIf{it.isNotEmpty()}?.let{Spacer(Modifier.height(14.dp));LaunchStepBar(it,app.ui.reduced)}
      Spacer(Modifier.height(10.dp))
      Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)){
       Spinner(18.dp);Txt(steps?.text?:(phase as? Phase.Starting)?.stage?:"",Tv.Row.copy(color=Tv.Muted),Modifier.saysStep(host))
      }
     }
    }
   }
  }
  val settings=app.playSettings
  val hold=remember{QualityHold()}
  var q by remember{mutableStateOf(Quality.GOOD)}
  if(phase is Phase.Playing){
   // Once a second: the notice always needs the receiver's counters; the host's figures only while the bar or the overlay shows them.
   LaunchedEffect(Unit){while(true){player.sample(host=settings.stats||player.menu);q=hold.feed(player.perf.let{quality(lossPct(it),it?.latencyMs)},SystemClock.elapsedRealtime());delay(1000)}}
  }
  val pos=BarPosition.of(settings.barPosition)
  if(phase is Phase.Playing&&settings.stats)PerfBar(player,Modifier.align(pos.alignment()))
  if(phase is Phase.Playing)q.notice?.let{text->
   val top=pos.alignment().let{it==Alignment.TopStart||it==Alignment.TopCenter||it==Alignment.TopEnd}
   // Beside the bar's edge, one row in from it while the bar shows.
   val inset=Tv.SafeY+if(settings.stats)36.dp else 0.dp
   val tint=if(q==Quality.POOR)Tv.Danger else Tv.Warn
   Row(Modifier.align(pos.alignment()).padding(horizontal=Tv.SafeX).padding(top=if(top)inset else 0.dp,bottom=if(top)0.dp else inset)
    .clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Scrim.copy(alpha=0.55f)).padding(horizontal=10.dp,vertical=4.dp),
    verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
    SettingIcon(R.drawable.ic_wifi_off,16.dp,tint);Txt(text,Tv.Caption.copy(color=tint))
   }
  }
  if(player.reconnecting){
   Row(Modifier.align(Alignment.Center).clip(RoundedCornerShape(Tv.CardRadius)).background(Tv.Scrim.copy(alpha=0.6f)).padding(horizontal=16.dp,vertical=10.dp),
    verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(10.dp)){
    Spinner(16.dp);Txt("Reconnecting",Tv.Row)
   }
  }
  if(phase is Phase.Playing&&settings.statsOverlay){
   // Below the network notice when it sits under the bar top left too (the notice row ends near 60 dp).
   val under=if(q.notice!=null&&settings.stats&&pos.alignment()==Alignment.TopStart)28.dp else 0.dp
   StreamStatsOverlay(player,Modifier.align(Alignment.TopStart).padding(start=Tv.SafeX,top=Tv.SafeY+40.dp+under))
  }
  if(phase is Phase.Playing)TextEntry(player,(player::motion).takeIf{captured})
  PlayOverlay(app)
 }
 // Play here moves a game from another device at once (the player answers it); closing
 // another game to start this one still asks, as progress may be lost.
 if(prompt!=null&&prompt.waiting){
  ConfirmWindow("${prompt.runningGame} is still running",prompt.confirmLabel,
   listOf("Close it to start ${prompt.game.name}","${prompt.runningGame} closes. Unsaved progress may be lost."),close={player.answer(false)}){player.answer(true)}
 }
 if(needs!=null)ExtensionWindow(needs.title.name,needs.launcher,player::answerLauncher)
 // The game renders more than the stream: asked once, Yes follows the game, No and B keep the size.
 val follow=player.resolutionQuestion
 val asked=title?.let{follow?.question(it.name)}
 if(asked!=null&&game!=null&&title!=null)ConfirmWindow(asked,"Yes",cancel="No",danger=false,close={player.answerResolution(false)}){player.answerResolution(true)}
}

/** A screen joined beside a lead shows the lead's whole picture with bars, never stretched to this TV's shape. */
private fun androidx.compose.foundation.layout.BoxScope.joinedFit(joined:Boolean,width:Int,height:Int)=
 if(joined&&width>0&&height>0)Modifier.align(Alignment.Center).aspectRatio(width.toFloat()/height) else Modifier.fillMaxSize()
