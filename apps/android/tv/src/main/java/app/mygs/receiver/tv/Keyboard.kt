package app.mygs.receiver.tv

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.unit.dp
import app.mygs.ui.*
import app.mygs.ui.LeftToRight

internal val TEXT_KEYS=listOf("1234567890","qwertyuiop","asdfghjkl-","zxcvbnm_.@")

/**
 * An on-screen keyboard for the remote and the controller: a grid of keys, then Shift, Space,
 * Delete and the action. The value shows above it (dots for a secret).
 */
@Composable
internal fun Keyboard(value:String,rows:List<String>,action:String,onChange:(String)->Unit,onDone:()->Unit,secret:Boolean=false,busy:Boolean=false){
 var upper by remember{mutableStateOf(false)}
 // It takes the page's place, and with it the focus: Compose had put that on the bar, where the keys would leave it.
 val first=remember{FocusRequester()}
 WindowFocus(first)
 // The keys keep their places and the typed value (an address, a password) reads left to right.
 LeftToRight{Column(verticalArrangement=Arrangement.spacedBy(8.dp)){
  Box(Modifier.width(560.dp).height(48.dp).clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Surface).padding(horizontal=16.dp),Alignment.CenterStart){
   Txt(value.ifEmpty{" "},Tv.ItemTitle.copy(letterSpacing=if(secret)androidx.compose.ui.unit.TextUnit(4f,androidx.compose.ui.unit.TextUnitType.Sp) else androidx.compose.ui.unit.TextUnit.Unspecified))
  }
  Spacer(Modifier.height(6.dp))
  rows.forEachIndexed{r,row->
   Row(horizontalArrangement=Arrangement.spacedBy(8.dp)){
    row.forEachIndexed{i,k->
     val ch=if(upper&&k.isLetter())k.uppercaseChar() else k
     Box(Modifier.remembered("keyboard","$r:$i",first=r==0&&i==0).then(if(r==0&&i==0)Modifier.focusRequester(first) else Modifier).size(46.dp).tvFocus({onChange(value+ch)},radius=Tv.ControlRadius,grow=0.12f,cue=Cue.NAVIGATE)
      .clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Raised),Alignment.Center){Txt(ch.toString(),Tv.ScreenTitle)}
    }
   }
  }
  Row(horizontalArrangement=Arrangement.spacedBy(8.dp)){
   if(rows===TEXT_KEYS)TvButton(if(upper)"abc" else "ABC",{upper=!upper})
   if(rows===TEXT_KEYS)TvButton("Space",{onChange("$value ")})
   TvButton("Delete",{onChange(value.dropLast(1))},glyph=Glyph.BACK)
   TvButton(action,onDone,kind=ButtonKind.PRIMARY,busy=busy)
  }
 }}
}
