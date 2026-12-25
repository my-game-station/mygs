package app.mygs.receiver.tv

import android.os.SystemClock
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mygs.ui.Cue
import app.mygs.ui.group.CircleStyle
import app.mygs.ui.group.NumberCircle
import app.mygs.ui.group.countdown
import app.mygs.ui.LocalRowFill

// The pairing cards on the TV (one look with the desktop and the phone, pairing-look.md): one centred card, 560 dp wide,
// padding 36, 24 between blocks, every button the same size.

/** The card's width, its padding, and the width each of its buttons gets (two share a row in equal halves). */
internal val PAIR_CARD=560.dp
private val PAIR_PAD=36.dp
private val PAIR_GAP=24.dp
private val BUTTON_GAP=12.dp
internal val PAIR_BUTTON:Dp=(PAIR_CARD-PAIR_PAD*2-BUTTON_GAP)/2

/** One centred card over the page, everything on its axis. [start] keeps it inside the Launcher's content area. [scroll] for content that may be taller than the screen. */
@Composable
internal fun PairCard(start:Dp,scroll:Boolean=false,content:@Composable ColumnScope.()->Unit){
 Box(Modifier.fillMaxSize().padding(horizontal=start),contentAlignment=Alignment.Center){
  Column(Modifier.width(PAIR_CARD).clip(RoundedCornerShape(Tv.CardRadius)).background(Tv.Surface)
   .border(1.dp,Tv.Line,RoundedCornerShape(Tv.CardRadius))
   .then(if(scroll)Modifier.verticalScroll(rememberScrollState()) else Modifier).padding(PAIR_PAD),
   horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(PAIR_GAP),content=content)
 }
}

/** The card's title, centred, at most two lines. */
@Composable
internal fun PairTitle(text:String)=Txt(text,Tv.PageTitle.copy(textAlign=TextAlign.Center),Modifier.fillMaxWidth(),2)

/** The card's one muted line, centred. */
@Composable
internal fun PairLine(text:String)=Txt(text,Tv.Row.copy(color=Tv.Muted,textAlign=TextAlign.Center),Modifier.fillMaxWidth(),2)

/** One label of the card's buttons: secondary (Cancel, Reject, Close) on the left, the main or danger action on the right. */
internal class PairAction(val label:String,val kind:ButtonKind,val onClick:()->Unit)

/**
 * The card's buttons: one centred, or two in equal halves. Focus starts on [focus] (an index into [actions]) when the
 * card opens; a danger action never takes it first. A card that appears on its own (an ask, a refusal) passes [memory],
 * so it takes focus the way a page does: not off the tab bar, and again once the window has focus.
 */
@Composable
internal fun PairButtons(vararg actions:PairAction,focus:Int?=0,key:Any?=Unit,memory:String?=null){
 val first=remember(key){FocusRequester()}
 Row(horizontalArrangement=Arrangement.spacedBy(BUTTON_GAP)){
  actions.forEachIndexed{i,a->
   val takes=if(i!=focus)Modifier else if(memory!=null)Modifier.remembered("group",memory,first=true) else Modifier.focusRequester(first)
   WindowButton(a.label,a.onClick,Modifier.width(PAIR_BUTTON).height(44.dp).then(takes),kind=a.kind)
  }
 }
 if(focus!=null&&memory==null)LaunchedEffect(key){runCatching{first.requestFocus()}}
}

/**
 * The TV's keys on a number circle: the move sound when focus arrives from a key, and a controller's A, which the
 * Launcher keeps from becoming the centre key: it picks on release. The centre key and Enter reach the circle's own click.
 */
@Composable
internal fun circleKeys(pick:()->Unit):Modifier{
 val ui=LocalTvUi.current
 val pressed=remember{booleanArrayOf(false)}
 return Modifier.onFocusChanged{if(it.isFocused&&SystemClock.uptimeMillis()-ui.lastMoveAt<250)ui.cueMove();if(!it.isFocused)pressed[0]=false}
  .onPreviewKeyEvent{
   if(it.key!=Key.ButtonA)false else {
    when(it.type){
     KeyEventType.KeyDown->pressed[0]=true
     KeyEventType.KeyUp->if(pressed[0]){pressed[0]=false;pick()}
    }
    true
   }
  }
}

/** This device's own ask: the title, its two digits in one large circle, the time left, and Cancel. */
@Composable
internal fun AskingCard(title:String,digits:Int,secondsLeft:Int,start:Dp,cancel:()->Unit)=PairCard(start){
 PairTitle(title)
 NumberCircle(digits,120.dp,CircleStyle.REQUESTER)
 PairLine(countdown(secondsLeft))
 PairButtons(PairAction("Cancel",ButtonKind.SECONDARY,cancel),memory="asking")
}

/** A question with Cancel and its action ([danger] draws it red and keeps first focus on Cancel). */
@Composable
internal fun ConfirmCard(title:String,line:String?,action:String,danger:Boolean,start:Dp,cancel:()->Unit,confirm:()->Unit)=PairCard(start){
 PairTitle(title)
 line?.let{PairLine(it)}
 PairButtons(PairAction("Cancel",ButtonKind.SECONDARY,cancel),PairAction(action,if(danger)ButtonKind.DANGER else ButtonKind.PRIMARY,confirm),focus=if(danger)0 else 1)
}

/** A message with one button: a refusal, or this device removed from its group. */
@Composable
internal fun NoticeCard(title:String,button:String,start:Dp,close:()->Unit)=PairCard(start){
 PairTitle(title)
 PairButtons(PairAction(button,ButtonKind.SECONDARY,close),memory="notice")
}

/** Two alone devices pair: this one names the new group first, then picks. Focus starts on Continue. */
@Composable
internal fun NameGroupCard(title:String,name:String,request:String,start:Dp,edit:()->Unit,next:()->Unit)=PairCard(start){
 PairTitle(title)
 // A field's raised fill: the card is the surface colour, so a plain row would only show when focused.
 androidx.compose.runtime.CompositionLocalProvider(LocalRowFill provides Tv.Raised){InfoRow("Group name",name,Modifier.fillMaxWidth(),edit)}
 PairButtons(PairAction("Continue",ButtonKind.PRIMARY,next),key=request,memory="name")
}
