package app.mygs.receiver.tv

import android.os.SystemClock
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.ui.Alignment
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.repeatOnLifecycle
import app.mygs.core.asks.AskToast
import app.mygs.core.asks.HostAsk
import app.mygs.core.asks.JoinAsk
import app.mygs.core.group.GroupStatus
import app.mygs.core.group.Screen
import app.mygs.core.library.GameJob
import app.mygs.core.library.LAUNCHER_ADD
import app.mygs.core.library.LAUNCHER_OWN_COPY
import app.mygs.core.library.LauncherNeeded
import app.mygs.core.library.Title
import app.mygs.core.library.cancelWords
import app.mygs.ui.AskCard
import app.mygs.ui.AskLook
import app.mygs.ui.Cue
import app.mygs.ui.LocalAskButton
import app.mygs.ui.LocalControls
import app.mygs.ui.PadKeysInDialog
import app.mygs.ui.QuestionContent
import app.mygs.ui.SettingMenuHost
import app.mygs.ui.askButtons
import app.mygs.ui.askFrom
import app.mygs.ui.askTitle
import app.mygs.ui.group.approverTitle
import app.mygs.ui.group.invitedTitle
import app.mygs.ui.joinButtons
import kotlinx.coroutines.delay
import app.mygs.core.library.Game
import app.mygs.receiver.BuildConfig

// A host's questions on the TV: the toast, the window and the join request's numbers. What shows and when
// is [app.mygs.core.asks.AskCenter]'s; the list is [NoticeLayer]'s.

/** How long a question's toast is seen (docs/design.md section 6: needs-you items). */
internal const val TOAST_MS=10_000L

/** A toast's time: it runs only while the toast is seen. */
internal class ToastTime(private val ms:Long=TOAST_MS){
 private var id:String?=null
 private var spent=0L
 private var since:Long?=null
 /** How long the toast [next] still has from [now]; null while there is none or it is hidden. */
 fun left(next:String?,seen:Boolean,now:Long):Long?{
  if(next!=id){id=next;spent=0;since=null}
  since?.let{spent+=now-it}
  since=now.takeIf{seen&&next!=null}
  return since?.let{(ms-spent).coerceAtLeast(0)}
 }
}

/** Nothing lies over the place of the banners and the toast. */
internal fun bannerRoom(nav:TvNav)=!nav.noticesOpen&&!nav.searchOpen&&nav.layer==null&&!nav.shortcutsOpen
/** The remote's held Back opens the list: only with a toast up, and not over what keeps focus to itself. */
internal fun holdOpensList(toast:Boolean,overlay:Boolean)=toast&&!overlay
/** Select opens it on the top pages, and wherever a toast is up. */
internal fun selectOpensList(home:Boolean,toast:Boolean,overlay:Boolean)=!overlay&&(home||toast)

/** The request the group's screen shows, as the toast and the list name it. */
internal fun joinAsk(screen:Screen,status:GroupStatus?):JoinAsk? =when(screen){
 is Screen.Approving->JoinAsk(screen.request,approverTitle(screen.name,status?.group?.name),status?.group?.let{"${it.name} group"}.orEmpty())
 is Screen.Invited->JoinAsk(screen.request,invitedTitle(screen),screen.from)
 else->null
}
/** The copy of a game that [a] is about, for Play again. */
internal fun copyOf(titles:List<Title>,a:HostAsk)=titles.firstNotNullOfOrNull{t->t.copies.firstOrNull{it.hostId==a.hostId&&it.id==a.ask.game}?.let{t to it}}
/** Whether Play of [game] asks its host first: never a Resume, nor a Play that answers the host's own launch question. */
internal fun asksFirst(game:Game,launchAction:String?)=game.asks&&launchAction==null&&!game.isPlaying
/** A Play that waited for its question, or that an answer asks for: dropped when another game began to stream meanwhile. */
internal fun unlessPlaying(playing:()->Boolean,play:()->Unit){if(!playing())play()}
/** The Devices page draws a join request itself: no toast, and no numbers over it. */
internal fun joinIsOnPage(top:Route)=top==Route.Home(Tab.DEVICES)
/** Open on a join request's card. */
internal fun openJoin(app:TvApp){if(!joinIsOnPage(app.nav.top))app.asks.openNumbers()}

/** The TV's card: the notifications' surface and edge, and two lines for an answer of 20 characters. */
internal val TV_ASK=AskLook(Tv.Surface,Tv.Raised,BorderStroke(NEEDS_YOU_EDGE,Tv.Accent),pad=16.dp,gap=14.dp,buttonHeight=44.dp,lines=2)

/** The question on screen, or the join request's numbers, and what the group asks now. */
@Composable
internal fun QuestionWindows(app:TvApp){
 val asks=app.asks
 val join=joinAsk(app.group.screen,app.group.status)
 LaunchedEffect(join,asks){if(join?.request!=asks.join?.request)app.joinSince=System.currentTimeMillis();asks.joins(join)}
 // The list, by whichever way it opened or closed.
 LaunchedEffect(app.nav.noticesOpen,asks){if(app.nav.noticesOpen)asks.openList() else asks.closeList()}
 asks.window?.let{a->key(a.key){QuestionWindow(app,a)}}
 if(asks.numbers&&join!=null){
  val state=rememberJoinRequest(app.group)
  CardWindow({if(!state.back())asks.closeNumbers()},opaque=state.typing!=null){JoinRequest(app.group,state,0.dp)}
 }
}

/** The black over the screen behind a card's window. */
internal const val WINDOW_DIM=0.72f

/** Back in a card's window: what is open in it (a choice list, a text field) closes first. */
internal fun windowBack(inside:TvNav,close:()->Unit){if(inside.onBack?.invoke()!=true)close()}

/**
 * A card over the dimmed screen in a window of its own, so it works over an open panel and gives focus back where it was.
 * The remote's Back, B and Escape run [close]. It has its own [TvNav]: the page's focus memory and Back stay the page's.
 */
@Composable
internal fun CardWindow(close:()->Unit,opaque:Boolean=false,content:@Composable ()->Unit){
 val ui=LocalTvUi.current
 val nav=remember{TvNav()};val controls=remember(ui,nav){tvControls(ui,nav)}
 val now=rememberUpdatedState(close)
 val back={ui.cue(Cue.BACK);windowBack(nav,now.value)}
 Dialog(onDismissRequest=back,properties=DialogProperties(usePlatformDefaultWidth=false,decorFitsSystemWindows=false)){
  PadKeysInDialog()
  val window=(LocalView.current.parent as? DialogWindowProvider)?.window
  LaunchedEffect(window){window?.setDimAmount(0f)}
  CompositionLocalProvider(LocalNav provides nav,LocalControls provides controls,LocalAskButton provides if(BuildConfig.LAUNCHER)LAUNCHER_ANSWER else null){
   Box(Modifier.fillMaxSize().background(if(opaque)Tv.Background else Tv.Scrim.copy(alpha=WINDOW_DIM)).onPreviewKeyEvent{e->
    val down=e.type==KeyEventType.KeyDown
    when(e.key){
     // The move sounds go by the last direction key, which the page does not see here.
     Key.DirectionUp,Key.DirectionDown,Key.DirectionLeft,Key.DirectionRight->{if(down)ui.moved() else ui.released();false}
     Key.ButtonB,Key.Escape->{if(!down&&!e.nativeKeyEvent.isCanceled)back();true}
     else->false
    }
   }.padding(horizontal=Tv.SafeX,vertical=Tv.SafeY)){content()}
  }
 }
}

/** MyGS Launcher: an answer in a window, filled only while it has focus. */
private val LAUNCHER_ANSWER:@Composable (String,Modifier,Boolean,Boolean,androidx.compose.ui.graphics.Color,()->Unit)->Unit={label,modifier,_,danger,_,press->
 WindowButton(label,press,modifier,if(danger)ButtonKind.DANGER else ButtonKind.SECONDARY,maxLines=2)
}

/** How long a new window may take to get its focus. */
private const val FOCUS_FRAMES=120

/**
 * Android focuses a new window's first button by itself, which may be the dangerous one: [first] takes focus as soon as
 * the window has it, and again when [key] changes.
 */
@Composable
internal fun WindowFocus(first:FocusRequester,key:Any?=Unit){
 val view=LocalView.current
 LaunchedEffect(key){repeat(FOCUS_FRAMES){withFrameNanos{};if(runCatching{first.requestFocus()}.getOrDefault(false)&&view.hasWindowFocus())return@LaunchedEffect}}
}

/**
 * A question in the card's window: its title, [lines] under it, and [answers] two to a row, so every one stands on the
 * screen. It opens on answer [start], and again when [key] changes; Back is [close].
 */
@Composable
internal fun AnswerWindow(title:String,answers:List<PairAction>,start:Int,close:()->Unit,key:Any?=Unit,lines:(@Composable ColumnScope.()->Unit)?=null)=CardWindow(close){
 val first=remember{FocusRequester()}
 WindowFocus(first,key)
 PairCard(0.dp,scroll=true){
  PairTitle(title)
  lines?.let{Column(Modifier.fillMaxWidth(),verticalArrangement=Arrangement.spacedBy(8.dp),content=it)}
  Column(verticalArrangement=Arrangement.spacedBy(12.dp),horizontalAlignment=Alignment.CenterHorizontally){
   answers.withIndex().chunked(2).forEach{row->
    Row(horizontalArrangement=Arrangement.spacedBy(12.dp)){
     row.forEach{(i,a)->WindowButton(a.label,a.onClick,Modifier.width(PAIR_BUTTON).height(44.dp).then(if(i==start)Modifier.focusRequester(first) else Modifier),kind=a.kind)}
    }
   }
  }
 }
}

/** A question of the app's own: [cancel], then [action]. When that loses something ([danger]) it is red and the window opens on [cancel], else on the action. */
@Composable
internal fun ConfirmWindow(title:String,action:String,lines:List<String> =emptyList(),cancel:String="Cancel",danger:Boolean=true,close:()->Unit,confirm:()->Unit)=
 AnswerWindow(title,listOf(PairAction(cancel,ButtonKind.SECONDARY,close),PairAction(action,if(danger)ButtonKind.DANGER else ButtonKind.PRIMARY,confirm)),
  if(danger)0 else 1,close,lines=lines.takeIf{it.isNotEmpty()}?.let{{lines.forEach{PairLine(it)}}})

/** [game] needs an extension to start: add it, or play the game's own copy when it has one; null is no answer. */
@Composable
internal fun ExtensionWindow(game:String,ask:LauncherNeeded,answer:(String?)->Unit)=AnswerWindow(ask.question,listOfNotNull(
 PairAction("Cancel",ButtonKind.SECONDARY){answer(null)},
 PairAction("Install add-on",ButtonKind.PRIMARY){answer(LAUNCHER_ADD)},
 if(ask.ownCopy)PairAction("Use the game's own copy",ButtonKind.SECONDARY){answer(LAUNCHER_OWN_COPY)} else null,
),1,{answer(null)}){PairLine(game)}

/** Cancelling [job] on [title]: its files stay, so nothing is lost. */
@Composable
internal fun CancelWindow(title:String,job:GameJob,close:()->Unit,confirm:()->Unit){
 val words=cancelWords(job)
 ConfirmWindow("Cancel $title?",words.cancel,cancel=words.keep,danger=false,close=close,confirm=confirm)
}

/** One question. Closed unanswered it stays in the list. */
@Composable
private fun QuestionWindow(app:TvApp,a:HostAsk){
 val asks=app.asks
 CardWindow(asks::closeWindow){
  val first=remember{FocusRequester()}
  WindowFocus(first,a.ask.revision)
  SettingMenuHost(Modifier.fillMaxSize()){
   PairCard(0.dp,scroll=true){
    QuestionContent(a,first,asks.error(a),asks.sending(a),title=Tv.PageTitle,centred=true){choice,values->asks.answer(a,choice,values)}
   }
  }
 }
}

/**
 * The toast under the bell: one question or join request, seen for [TOAST_MS]. It never takes focus: Select, or Back held
 * on the remote, opens the notifications with its card first.
 */
@Composable
internal fun QuestionToast(app:TvApp,modifier:Modifier){
 val asks=app.asks;val nav=app.nav
 val toast=asks.toast
 val id=when(toast){is AskToast.Question->toast.ask.key;is AskToast.Join->toast.ask.request;null->null}
 val onPage=toast is AskToast.Join&&joinIsOnPage(nav.top)
 LaunchedEffect(onPage,id){if(onPage)asks.toastLeft()}
 val seen=toast!=null&&!onPage&&bannerRoom(nav)&&asks.window==null&&!asks.numbers
 val time=remember{ToastTime()}
 val lifecycle=androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
 // Behind another app or in standby its time stands still.
 LaunchedEffect(id,seen){lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED){
  try{time.left(id,seen,SystemClock.uptimeMillis())?.let{delay(it);asks.toastLeft()}}finally{time.left(id,false,SystemClock.uptimeMillis())}
 }}
 DisposableEffect(seen){nav.questionUp=seen;onDispose{nav.questionUp=false}}
 BannerSlide(toast.takeIf{seen},modifier.width(400.dp),app.ui.reduced){t->
  val quiet:(Int)->Modifier={Modifier.focusProperties{canFocus=false}}
  val hint:(@Composable androidx.compose.foundation.layout.RowScope.()->Unit)?=if(nav.panelShown&&!nav.noticesOpen)null else{{
   val family=app.ui.padFamily
   if(family!=null)PadGlyph(PadKey.SELECT,family)
   else Txt("Hold Back",Tv.Caption.copy(color=Tv.Foreground),Modifier.clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Raised).padding(horizontal=8.dp,vertical=3.dp))
   Txt("Answer",Tv.Caption)
  }}
  when(t){
   is AskToast.Question->AskCard(askFrom(t.ask),null,askTitle(t.ask),askButtons(t.ask,fill=false,{asks.openWindow(t.ask)}){asks.answer(t.ask,it)},
    error=asks.error(t.ask),busy=asks.sending(t.ask),button=quiet,hint=hint,picture={NoticeIconView(NoticeIcon.Mygs)},look=TV_ASK)
   is AskToast.Join->AskCard(t.ask.from,null,t.ask.title,joinButtons{openJoin(app)},button=quiet,hint=hint,picture={NoticeIconView(NoticeIcon.Mygs)},look=TV_ASK)
  }
 }
}
