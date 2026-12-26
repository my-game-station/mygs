package app.mygs.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import app.mygs.core.updates.UpdateRow

/** The accent on the card at the icon's side; it is gone by the middle. */
private const val WASH=0.34f
/** The halo stands still and is no focus: a part of a lifted card's. */
private const val HALO=0.7f

/**
 * The newer version of this app on top of Downloads, unlike any download: MyGS's own box ([icon] wide) where a game has its
 * cover, a blue wash from its side and a soft halo. [below]: the button takes the whole width under the text. [button]
 * draws it. While the update runs there is none and the card takes [alone] in its place; focus that was on the one that
 * goes is given to the one that comes by [refocus].
 */
@Composable
fun UpdateCard(row:UpdateRow,icon:Dp,modifier:Modifier=Modifier,below:Boolean=false,alone:Modifier,refocus:()->Unit,button:@Composable (Modifier,String)->Unit){
 val z=LocalControls.current.sizes;val shape=RoundedCornerShape(z.cardRadius)
 val label=row.button
 val had=remember{booleanArrayOf(false)}
 // Read as the button comes or goes: once it is gone its focus is too.
 val was=remember(label==null){had[0]}
 LaunchedEffect(label==null){if(was){withFrameNanos{};refocus()}}
 Column(modifier.onFocusChanged{had[0]=it.hasFocus}.liftGlow(z.cardRadius,MygsColors.Accent.toArgb()){HALO}.then(if(label==null)alone else Modifier).fillMaxWidth().clip(shape).background(MygsColors.Surface)
  .drawBehind{
   val from=if(layoutDirection==LayoutDirection.Rtl)size.width else 0f
   drawRect(Brush.horizontalGradient(listOf(MygsColors.Accent.copy(alpha=WASH),Color.Transparent),from,size.width/2))
  }.padding(16.dp),verticalArrangement=Arrangement.spacedBy(14.dp)){
  Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(16.dp)){
   Image(painterResource(R.drawable.mygs_box),null,Modifier.size(icon))
   Column(Modifier.weight(1f),verticalArrangement=Arrangement.spacedBy(4.dp)){
    BasicText(row.title,style=if(below)z.section else z.infoTitle,maxLines=2)
    row.note?.let{BasicText(it,style=z.row.copy(color=if(row.stopped)MygsColors.Foreground else MygsColors.Muted),maxLines=2)}
    row.percent?.let{ProgressLine(it/100f,true,MygsColors.Accent,MygsColors.Line,Modifier.padding(top=6.dp).height(4.dp).clip(CircleShape))}
   }
   if(label!=null&&!below)button(Modifier,label)
  }
  if(label!=null&&below)button(Modifier.fillMaxWidth(),label)
 }
}
