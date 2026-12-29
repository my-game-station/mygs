package app.mygs.phone

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.TextAutoSize
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import app.mygs.ui.BasicText
import app.mygs.ui.Cue
import app.mygs.ui.MygsColors
import app.mygs.ui.Spinner
import app.mygs.ui.PadKeysInDialog

/** What an answer in a question's window is: the one it opens on, another, one that loses something, or one that cannot be used yet. */
enum class Answer{MAIN,PLAIN,DANGER,OFF}
/**
 * An answer's fill and ink. With touch nothing is focused and the main one is filled; with a controller only the focused
 * one is, as in the launcher; the others have the [rest] fill, lighter than what they stand on. A dangerous one has red words, and a red fill only while focused.
 */
internal fun answerLook(a:Answer,focused:Boolean,touch:Boolean,rest:Color=MygsColors.Raised):Pair<Color,Color> =when{
 a==Answer.OFF->rest to MygsColors.Muted
 a==Answer.DANGER->if(focused)MygsColors.DangerFill to MygsColors.Foreground else rest to MygsColors.Danger
 focused||touch&&a==Answer.MAIN->MygsColors.Accent to MygsColors.OnAccent
 else->rest to MygsColors.Foreground
}

/** What a nearby device's button says while that device is asked: a small spinner and "Asking" ([app.mygs.core.group.GroupController.sending]). */
@Composable
internal fun Asking(ink:Color)=Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
 Spinner(14.dp,ink)
 BasicText("Asking",style=Phone.Button.copy(color=ink),maxLines=1)
}

/** A button's label shrinks a little before it loses a letter: narrow phones with large text. */
internal val LABEL_FIT=TextAutoSize.StepBased(minFontSize=11.sp,maxFontSize=Phone.Button.fontSize,stepSize=0.25.sp)

/** [asking]: [Asking] stands in place of the label. */
@Composable
fun AnswerButton(label:String,answer:Answer,modifier:Modifier,cue:Cue=Cue.CONFIRM,rest:Color=MygsColors.Raised,asking:Boolean=false,onClick:()->Unit){
 var focused by remember{mutableStateOf(false)}
 val (fill,ink)=answerLook(answer,focused,LocalInputModeManager.current.inputMode==InputMode.Touch,rest)
 Box(modifier.onFocusChanged{focused=it.isFocused}.phoneFocus(onClick,cue=cue,look=PhoneLook.FILL).clip(RoundedCornerShape(Phone.ControlRadius)).background(fill).heightIn(min=Phone.RowHeight).padding(horizontal=8.dp,vertical=4.dp),contentAlignment=Alignment.Center){
  if(asking)Asking(ink) else BasicText(label,style=Phone.Button.copy(color=ink,textAlign=TextAlign.Center),maxLines=2,autoSize=LABEL_FIT)
 }
}
@Composable
fun DialogButton(label:String,answer:Answer,modifier:Modifier,cue:Cue=Cue.CONFIRM,onClick:()->Unit)=AnswerButton(label,answer,modifier.width(112.dp),cue,onClick=onClick)
/** The same button in the windows and cards the phone shares with the TV. */
internal val PHONE_ANSWER:@Composable (String,Modifier,Boolean,Boolean,Color,()->Unit)->Unit={label,modifier,main,danger,rest,press->
 AnswerButton(label,if(danger)Answer.DANGER else if(main)Answer.MAIN else Answer.PLAIN,modifier,rest=rest,onClick=press)
}

/** A typed field: the system keyboard by touch, Done submits. */
@Composable
fun Field(value:String,change:(String)->Unit,hint:String,modifier:Modifier,autoFocus:Boolean=false,done:()->Unit){
 val focus=remember{FocusRequester()}
 if(autoFocus)LaunchedEffect(Unit){withFrameNanos{};runCatching{focus.requestFocus()}}
 Box(modifier.height(Phone.RowHeight).clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Raised).padding(horizontal=10.dp),contentAlignment=Alignment.CenterStart){
  BasicTextField(value,change,Modifier.fillMaxWidth().focusRequester(focus),singleLine=true,textStyle=Phone.Row,cursorBrush=SolidColor(MygsColors.Accent),
   keyboardOptions=KeyboardOptions(imeAction=ImeAction.Done),keyboardActions=KeyboardActions(onDone={done()}))
  if(value.isEmpty())BasicText(hint,style=Phone.Row.copy(color=MygsColors.Muted))
 }
}

/** A dialog's buttons, 12 apart, the secondary first; each is [DIALOG_BUTTON] wide, a lone one centred by the dialog. */
@Composable
internal fun Buttons(content:@Composable RowScope.()->Unit)=Row(horizontalArrangement=Arrangement.spacedBy(12.dp),content=content)

/** Half a phone dialog's row: (480 - 2 x 24 - 12) / 2. */
internal val DIALOG_BUTTON=210.dp

/** The width inside [MygsDialog] on a screen [screen] wide: at most 480, less its padding. */
internal fun dialogInside(screen:Dp)=minOf(screen,480.dp)-48.dp

/** A dialog card, one centred column; B (with the back cue) and Back close it: the dialog has its own window, so its keys are caught here ([dialogKeys]). */
@Composable
internal fun MygsDialog(close:()->Unit,menu:Boolean=false,content:@Composable ()->Unit){
 Dialog(onDismissRequest=close,properties=DialogProperties(usePlatformDefaultWidth=false)){
  PadKeysInDialog()
  // 480 wide (narrower on a narrow screen) and centred; its content scrolls when taller than the screen. A [menu]'s rows stand closer, so its last one is in sight.
  Column(Modifier.then(if(LocalUpright.current)Modifier.padding(horizontal=16.dp) else Modifier).widthIn(max=480.dp).fillMaxWidth().solid(MygsColors.Line).dialogKeys(close)
   .verticalScroll(rememberScrollState()).padding(horizontal=24.dp,vertical=if(menu)12.dp else 24.dp),horizontalAlignment=Alignment.CenterHorizontally,verticalArrangement=Arrangement.spacedBy(if(menu)8.dp else 16.dp)){content()}
 }
}
