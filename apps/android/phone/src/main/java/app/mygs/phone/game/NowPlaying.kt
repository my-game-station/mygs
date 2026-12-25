package app.mygs.phone.game

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import app.mygs.ui.ArtShape
import app.mygs.ui.BasicText
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import app.mygs.core.art.ArtKind
import app.mygs.core.join.Roster
import app.mygs.core.library.Game
import app.mygs.phone.DialogFocus
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.dialogKeys
import app.mygs.phone.phoneFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.ChoiceKind
import app.mygs.ui.LiveDot
import app.mygs.ui.PlayerSeats
import app.mygs.ui.SeatSizes
import app.mygs.ui.rememberArt
import app.mygs.phone.Answer
import app.mygs.phone.PhoneLook
import app.mygs.phone.answerLook
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import app.mygs.ui.PadKeysInDialog
import app.mygs.phone.LocalUpright

// The phone's now-playing parts: the desktop's NowPlaying.svelte and its choice dialog.

/** One choice of a [ChoiceSheet]. */
class SheetChoice(val mark:String,val label:String,val detail:String,val kind:ChoiceKind,val pick:()->Unit)

/** The phone's prompt: a bottom sheet with the game's cover, what is happening, and choice cards; [safe] opens it on the last choice (Not now). */
@Composable
fun ChoiceSheet(app:PhoneApp,game:Game,title:String,from:String,answers:List<SheetChoice>,safe:Boolean=false,dismiss:()->Unit){
 // Where something would be lost the way out, last in [answers], comes first.
 val choices=if(safe)answers.takeLast(1)+answers.dropLast(1) else answers
 Dialog(onDismissRequest=dismiss,properties=DialogProperties(usePlatformDefaultWidth=false)){
  PadKeysInDialog()
  // Upright a question stands in the middle, as on the PC and the TV.
  val upright=LocalUpright.current
  Box(Modifier.fillMaxSize().padding(if(upright)20.dp else 0.dp),if(upright)Alignment.Center else Alignment.BottomCenter){
   val first=remember{FocusRequester()}
   DialogFocus(first)
   Column(Modifier.fillMaxWidth().widthIn(max=560.dp).clip(if(upright)RoundedCornerShape(Phone.CardRadius) else RoundedCornerShape(topStart=20.dp,topEnd=20.dp)).background(MygsColors.Surface)
    .dialogKeys(dismiss).verticalScroll(rememberScrollState()).padding(start=16.dp,end=16.dp,top=if(upright)18.dp else 10.dp,bottom=if(upright)18.dp else 22.dp),verticalArrangement=Arrangement.spacedBy(10.dp)){
    if(!upright)Box(Modifier.align(Alignment.CenterHorizontally).size(36.dp,4.dp).clip(RoundedCornerShape(2.dp)).background(MygsColors.Line))
    Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
     val cover=rememberArt(app.art,game,ArtKind.COVER,240,app.post)
     // Four answers leave less height for the cover: the last one stays in sight.
     Box((if(choices.size>3)Modifier.size(42.dp,56.dp) else Modifier.size(54.dp,72.dp)).clip(ArtShape).background(MygsColors.Raised)){
      cover?.let{Image(it,null,Modifier.fillMaxSize(),contentScale=ContentScale.Crop)}
     }
     Column(verticalArrangement=Arrangement.spacedBy(3.dp)){
      BasicText(title,style=Phone.ItemTitle,maxLines=2)
      if(from.isNotEmpty())from.lines().forEach{BasicText(it,style=Phone.Caption,maxLines=1)}
     }
    }
    choices.forEachIndexed{i,c->
     ChoiceRow(c,main=i==0,if(i==0)Modifier.focusRequester(first) else Modifier)
    }
   }
  }
 }
}

/** The pill under the title while the game runs: the breathing light and where it plays. */
@Composable
fun PlayingPill(text:String){
 Row(Modifier.clip(RoundedCornerShape(50)).background(MygsColors.Ok.copy(alpha=0.16f)).padding(horizontal=10.dp,vertical=4.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
  LiveDot(8.dp)
  BasicText(text,style=Phone.Caption.copy(color=MygsColors.Ok),maxLines=1)
 }
}

/** The four player seats on the phone; an empty one joins, ◀ ▶ under a taken one swap it. */
@Composable
fun PhoneSeats(roster:Roster,join:()->Unit,move:(Int,Int)->Unit){
 PlayerSeats(roster,SeatSizes.PHONE,seat={_,p->if(p==null)Modifier.phoneFocus(join,radius=Phone.CardRadius) else Modifier},hint={p->
  Row(Modifier.padding(top=4.dp),horizontalArrangement=Arrangement.spacedBy(6.dp)){
   if(p.player>1)Arrow("◀"){move(p.player,p.player-1)}
   if(p.player<4)Arrow("▶"){move(p.player,p.player+1)}
  }
 })
}

/** One answer in a [ChoiceSheet], with the fill and ink of every window's ([answerLook]): its mark, its label and one line about what it does. */
@Composable
private fun ChoiceRow(c:SheetChoice,main:Boolean,modifier:Modifier){
 var focused by remember{mutableStateOf(false)}
 val (fill,ink)=answerLook(if(c.kind==ChoiceKind.DANGER)Answer.DANGER else if(main)Answer.MAIN else Answer.PLAIN,focused,LocalInputModeManager.current.inputMode==InputMode.Touch)
 Row(modifier.onFocusChanged{focused=it.isFocused}.phoneFocus(c.pick,look=PhoneLook.FILL,grow=0.02f).fillMaxWidth().clip(RoundedCornerShape(Phone.ControlRadius)).background(fill)
  .heightIn(min=Phone.RowHeight).padding(horizontal=12.dp,vertical=if(c.detail.isEmpty())4.dp else 8.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(12.dp)){
  BasicText(c.mark,Modifier.width(24.dp),style=Phone.ScreenTitle.copy(color=ink,textAlign=TextAlign.Center))
  Column(verticalArrangement=Arrangement.spacedBy(2.dp)){
   BasicText(c.label,style=Phone.Row.copy(color=ink,fontWeight=FontWeight.SemiBold))
   if(c.detail.isNotEmpty())BasicText(c.detail,style=Phone.Caption.copy(color=if(fill==MygsColors.Raised)MygsColors.Muted else ink),maxLines=3)
  }
 }
}

@Composable
private fun Arrow(text:String,onClick:()->Unit){
 Box(Modifier.size(28.dp,22.dp).phoneFocus(onClick).clip(RoundedCornerShape(Phone.ControlRadius)).background(Color.White.copy(alpha=0.08f)),Alignment.Center){
  BasicText(text,style=Phone.Caption.copy(color=MygsColors.Foreground))
 }
}
