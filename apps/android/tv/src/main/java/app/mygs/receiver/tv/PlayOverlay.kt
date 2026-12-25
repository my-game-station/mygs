package app.mygs.receiver.tv

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.focusGroup
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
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
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import app.mygs.ui.R
import app.mygs.core.panel.*
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.ui.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONObject

/*
 * The in-game overlay: a sheet on the right over the running game, a rail of tabs beside one
 * column of rows, Leave last at the bottom of the rail. Reference, for layout and behaviour
 * only: the in-game panel of the MyGS Phone app (the GPL Moonlight Android fork). Nothing is
 * taken from it. Keys as in the game panel (GamePanelTabs.kt): the rail never takes focus,
 * LB/RB and LT/RT switch tabs, focus goes straight to the first row, B leaves an Advanced page
 * for its row and otherwise closes.
 */



private val RAIL=76.dp
private val SHEET=460.dp

/**
 * Where the overlay is: its tab and whether that tab's Advanced page is open. [toAdvancedRow]: Back left the
 * Advanced page, so focus goes to the Advanced row instead of the first row.
 */
class OverlayPlace(start:PlayTab) {
 var tab by mutableStateOf(start);private set
 var advanced by mutableStateOf(false);private set
 var toAdvancedRow=false;private set
 /** LB/RB and LT/RT: the next or previous tab, round past the ends, on its main page. */
 fun step(delta:Int){tab=stepTab(ORDER,tab,delta);advanced=false;toAdvancedRow=false}
 fun openAdvanced(){advanced=true;toAdvancedRow=false}
 /** B or Back: true when it left the Advanced page; false when the overlay itself closes. */
 fun back():Boolean{if(!advanced)return false;advanced=false;toAdvancedRow=true;return true}
 /** The rows the open page shows: the main ones, or those of the Advanced page. */
 fun rows(all:List<PlayRow>)=all.filter{it.advanced==advanced}
 companion object {
  val ORDER=PlayTab.order(phone=false)
  /** The tab last open comes back at the next opening, except Leave: A there must not close the game by accident. */
  fun reopen(last:PlayTab)=last.takeIf{it!=PlayTab.LEAVE}?:PlayTab.PICTURE
  /** What the close prompt names on its one line ([restartPrompt]); null shows no prompt and the overlay closes. */
  fun prompt(pending:List<PlayRow>)=pending.map{it.title}.takeIf{it.isNotEmpty()}
 }
}

/** This TV's network for Info. */
private fun linkOf(ctx:Context)=runCatching{ctx.getSystemService(ConnectivityManager::class.java)?.let{it.getNetworkCapabilities(it.activeNetwork)}}.getOrNull()?.let{
 when{it.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)->"Wi-Fi";it.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)->"Ethernet";else->null}
}

/** The game stays visible under a light scrim; the sheet, slightly see-through, slides in from the right. */
@Composable
fun PlayOverlay(app:TvApp){
 val player=app.player
 val open=player.menu;val reduced=app.ui.reduced
 val game=(player.phase as? Phase.Playing)?.game
 val live=player.live
 var page by remember(game?.hostId,game?.id,live?.session){mutableStateOf<Page?>(null)}
 if(live!=null)SideEffect{live.save=liveSave(app.playSettings,app.ui.settings)}
 LaunchedEffect(open,game?.hostId,game?.id,live?.session){
  if(open&&game!=null&&live!=null){
   val fetched=withContext(Dispatchers.IO){
    app.hostValues.readControllerType(game)
    app.hostValues.readLayouts(game)
    app.model.feature(game.hostId,"GET","/mygs/v1/games/${game.id}/page")
     ?.takeIf{it.status==200}?.let{runCatching{parsePage(it.body.toString(Charsets.UTF_8))}.getOrNull()}
   }
   if(player.live===live&&fetched!=null)page=fetched
  }
 }
 val ctx=LocalContext.current
 // The shared rows (core/panel/PlaySettings.kt) and what decides them.
 val c=PlayContext(player,app.ui.settings,app.support,app.playSettings,page=page,guide=if(player.hasPad)player::guideButton else null,keyboard={player.openKeyboard()},paste={clipboardText(ctx)?.let(player::pasteAsTyping)},microphone={if(it)app.askMicrophone()},pad=app.hostValues.padChoice(game),layout=app.hostValues.layoutChoice(game))
 // A close with a restart-class change pending keeps the overlay open on the prompt ([StreamPlayer.closeMenu]).
 var prompt by remember{mutableStateOf<List<String>?>(null)}
 val now by rememberUpdatedState(c)
 DisposableEffect(player){player.restartAsk={OverlayPlace.prompt(restartPrompt(now))?.also{prompt=it}!=null};onDispose{player.restartAsk=null}}
 LaunchedEffect(open){if(!open)prompt=null}
 var last by remember{mutableStateOf(PlayTab.PICTURE)}
 AnimatedVisibility(open,enter=fadeIn(Motion.micro()),exit=fadeOut(Motion.micro())){
  Box(Modifier.fillMaxSize().background(Tv.Scrim.copy(alpha=0.3f)))
 }
 AnimatedVisibility(open,
  enter=fadeIn(Motion.micro())+if(reduced)EnterTransition.None else slideInHorizontally(Motion.peer()){it/8},
  exit=fadeOut(Motion.micro())+if(reduced)ExitTransition.None else slideOutHorizontally(Motion.micro()){it/8}){
  // A choice row's list draws over the sheet; Back closes it first, and closing the overlay closes it too.
  Box(Modifier.fillMaxSize(),Alignment.CenterEnd){SettingMenuHost(Modifier.width(SHEET).fillMaxHeight()){
   val menu=LocalSettingMenu.current
   BackHandler(menu?.open!=null){menu?.close()}
   LaunchedEffect(open){if(!open)menu?.close(focus=false)}
   Sheet(app,c,OverlayPlace.reopen(last)){last=it}
  }}
 }
 // Restart can lose progress: focus opens on Later, and B is Later.
 prompt?.takeIf{open}?.let{names->
  ConfirmWindow(RestartWords.TITLE,RestartWords.RESTART,listOf(names.joinToString(" · "),RestartWords.WARNING),RestartWords.LATER,
   close={prompt=null;restartLater(c);player.closeMenu()}){prompt=null;player.restartGame()}
 }
}

@Composable
private fun Sheet(app:TvApp,c:PlayContext,start:PlayTab,onTab:(PlayTab)->Unit){
 val player=app.player;val ui=app.ui;val page=c.page
 val place=remember{OverlayPlace(start)}
 val rows=remember{FocusRequester()}
 val advancedRow=remember{FocusRequester()}
 /** Holds focus without a ring while a tab's rows are replaced; focusable only then, so no arrow key finds it. */
 val anchor=remember{FocusRequester()}
 var parked by remember{mutableStateOf(false)}
 val anchorHeld=remember{booleanArrayOf(false)}
 val inRows=remember{booleanArrayOf(false)}
 /** Raised at the opening and by each change of page: once the rows are drawn, focus goes to the first, or back to Advanced. */
 var stepped by remember{mutableStateOf(1)}
 fun move(change:()->Unit){parked=true;runCatching{anchor.requestFocus()};change();stepped++}
 fun step(delta:Int){ui.cue(Cue.PAGE);move{place.step(delta)};onTab(place.tab)}
 // B on the Advanced page goes back to its row; an open choice list takes B first.
 val menu=LocalSettingMenu.current
 BackHandler(place.advanced&&menu?.open==null){ui.cue(Cue.BACK);move{place.back()}}
 // The host's page brings rows above the one focus opened on: until a key is pressed, go to the first row again.
 val moved=remember{booleanArrayOf(false)}
 val late=remember{page==null}
 LaunchedEffect(page!=null){if(late&&page!=null&&!moved[0]&&!place.advanced)move{}}
 // The first frames can come before focus can land: ask until it is inside the rows.
 LaunchedEffect(stepped,page!=null){
  withFrameNanos{};withFrameNanos{}
  val target=if(place.toAdvancedRow)advancedRow else rows
  repeat(20){if(inRows[0])return@LaunchedEffect;runCatching{target.requestFocus(FocusDirection.Enter)};withFrameNanos{}}
 }
 val scroll=rememberScrollState()
 LaunchedEffect(place.tab,place.advanced){scroll.scrollTo(0)}
 val ctx=LocalContext.current
 val link=remember{linkOf(ctx)}
 Row(Modifier.width(SHEET).fillMaxHeight().background(Tv.Background.copy(alpha=0.8f)).onKeyEvent{e->
  // LB/RB and LT/RT switch the tab in place, round past the ends; the rail itself never takes focus.
  val d=when(e.key){Key.ButtonL1,Key.ButtonL2->-1;Key.ButtonR1,Key.ButtonR2->1;else->return@onKeyEvent false}
  if(e.type==KeyEventType.KeyDown)step(d)
  true
 }){
  Column(Modifier.width(RAIL).fillMaxHeight().background(Tv.Scrim.copy(alpha=0.25f)).padding(horizontal=8.dp,vertical=Tv.SafeY),verticalArrangement=Arrangement.spacedBy(8.dp)){
   OverlayPlace.ORDER.forEach{t->
    if(t==PlayTab.LEAVE)Spacer(Modifier.weight(1f))
    RailTab(t,t==place.tab)
   }
  }
  Column(Modifier.weight(1f).fillMaxHeight().padding(start=12.dp,end=Tv.SafeX-8.dp,top=Tv.SafeY)){
   Box(Modifier.weight(1f).fillMaxWidth()){
    Box(Modifier.size(1.dp).focusRequester(anchor).focusProperties{canFocus=parked}
     .onFocusChanged{if(it.isFocused)anchorHeld[0]=true else if(anchorHeld[0]){anchorHeld[0]=false;parked=false}}
     .onKeyEvent{e->e.key==Key.DirectionLeft||e.key==Key.DirectionRight||e.key==Key.DirectionUp||e.key==Key.DirectionDown}.focusable())
    // Up and Down stay among the rows; Left and Right a row does not use do nothing.
    // Padding inside the scroll area keeps the focused row's ring from being clipped.
    Column(Modifier.fillMaxSize().focusRequester(rows).onFocusChanged{inRows[0]=it.hasFocus}
     .focusProperties{onExit={if(requestedFocusDirection==FocusDirection.Up||requestedFocusDirection==FocusDirection.Down)cancelFocusChange()}}
     .onPreviewKeyEvent{moved[0]=true;false}.focusGroup().onKeyEvent{e->e.key==Key.DirectionLeft||e.key==Key.DirectionRight}
     .verticalScroll(scroll).padding(8.dp),verticalArrangement=Arrangement.spacedBy(8.dp)){
     if(place.tab==PlayTab.LEAVE){
      // The sheet stays focused while it slides away: a press in that moment must not restart or close.
      if(player.canRestart)PanelRow(RestartWords.RESTART_GAME,onClick={if(player.menu)player.restartGame()})
      PanelRow(if(player.canClose)"Close game" else "Leave",ink=Tv.Danger,onClick={if(player.menu)player.closeGame()}){SettingIcon(R.drawable.ic_log_out,18.dp,Tv.Danger)}
     } else {
      val all=playRows(place.tab,c)
      val pending=pendingRestart(c)
      if(place.advanced)Section("Advanced")
      place.rows(all).forEach{row->key(row.key){
       SpecControl(row.spec)
       row.status(c,pending)?.let{Txt(it,Tv.Hint,Modifier.padding(start=12.dp),maxLines=2)}
      }}
      if(!place.advanced){
       val live=player.live
       if(place.tab==PlayTab.PICTURE&&page!=null&&live!=null)SourceOverlaySections(page,player,live)
       // What the player knows of this stream, one line each.
       if(place.tab==PlayTab.INFO)player.info(link).forEach{f->key(f.label){PanelValue(f.label,f.value,ink=if(f.level==Level.OK)Tv.Muted else levelColor(f.level))}}
       if(all.any{it.advanced})SpecControl(RowSpec.Link("overlay:advanced",SettingInfo("Advanced",""),"",open={move{place.openAdvanced()}}),Modifier.focusRequester(advancedRow))
      }
     }
    }
   }
  }
 }
}

@Composable
private fun SourceOverlaySections(page:Page,player:TvPlayer,live:LiveOverlaySettings){
 // Re-evaluate visible_if with the values the host confirmed in this session.
 val updated=page.copy(sections=page.sections.map{section->
  section.copy(items=section.items.map{item->
   if(item.id in live.confirmed)item.copy(value=live.confirmed[item.id]) else item
  })
 })
 updated.sectionsFor("overlay").forEach{section->key(section.id){
  Column(Modifier.focusGroup(),verticalArrangement=Arrangement.spacedBy(8.dp)){
   section.items.forEach{item->key(item.id){
    if(live.liveAvailable&&item.isLiveOverlayValue()){
     PageItemRow(item,updated,onValue={value->
      player.applyLive(JSONObject().put(item.id,encodePageValue(value)))
     },onPress={})
     if(live.isPending(item.id))Txt("Applying",Tv.Hint)
    }else ReadOnlyOverlayItem(item,updated)
    LiveFailureHint(live.failureFor(item.id))
   }}
  }
 }}
}

@Composable
private fun ReadOnlyOverlayItem(item:PageItem,page:Page){
 val row=when{
  item.isPairedPageValue()&&item.jobId==null->item.copy(disabledReason="Next start")
  item.kind=="info"->item.copy(raw=JSONObject(item.raw.toString()).put("copy",false))
  item.kind=="rows"||item.kind=="cards"->item
  else->null
 }
 if(row!=null)PageItemRow(row,page,onValue={},onPress={}) else PanelValue(item.label,"")
}

@Composable
private fun LiveFailureHint(failure:LiveOverlayFailure?){
 failure?.let{Txt(it.hint,Tv.Hint,maxLines=2)}
}

/** One rail entry: its icon and name; the open tab is tinted. Never focused. */
@Composable
private fun RailTab(tab:PlayTab,selected:Boolean){
 val ink=if(selected)Tv.Foreground else Tv.Muted
 Column(Modifier.fillMaxWidth().height(58.dp).clip(RoundedCornerShape(Tv.ControlRadius)).background(if(selected)Tv.AccentSoft else Color.Transparent),
  horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.Center){
  SettingIcon(tab.icon(),20.dp,ink)
  Spacer(Modifier.height(4.dp))
  Txt(tab.label,Tv.Caption.copy(color=ink,fontWeight=if(selected)FontWeight.SemiBold else FontWeight.Normal))
 }
}

@Composable
private fun Section(text:String)=Txt(text,Tv.Caption.copy(fontWeight=FontWeight.SemiBold),Modifier.padding(start=6.dp,top=6.dp))

/** Where a live overlay pick is saved: the game's settings, or nowhere while the stream plays on the general ones (a matrix run). */
internal fun liveSave(play:ClientSettings,general:ClientSettings):(Map<String,Any?>)->Unit=if(play===general){_->}else play::saveLive
