package app.mygs.phone.play

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import app.mygs.core.stream.Quality
import app.mygs.core.stream.notice
import app.mygs.phone.Phone
import app.mygs.ui.MygsColors
import app.mygs.ui.R

/** A chip on the stream while the link is FAIR or POOR; nothing while it is GOOD. */
@Composable
fun ConnectionChip(q:Quality,modifier:Modifier=Modifier){
 val text=q.notice?:return
 val tint=if(q==Quality.POOR)MygsColors.Danger else MygsColors.Warn
 Row(modifier.clip(RoundedCornerShape(Phone.ControlRadius)).background(MygsColors.Scrim.copy(alpha=0.55f)).padding(horizontal=8.dp,vertical=4.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(4.dp)){
  Image(painterResource(R.drawable.ic_wifi_off),null,Modifier.size(14.dp),colorFilter=ColorFilter.tint(tint))
  BasicText(text,style=Phone.Caption.copy(color=tint))
 }
}
