package app.mygs.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
// Figures stay in English and read left to right in every language.
import androidx.compose.foundation.text.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import app.mygs.core.stream.PerfItem

/**
 * The performance bar's one line: each figure a bold label in its kind's colour, then its value in its level's
 * colour, on a see-through pill. The TV and the phone pass their own type, radius, padding and gaps; nothing when empty.
 */
@Composable
fun StatsRow(items:List<PerfItem>,labelStyle:TextStyle,valueStyle:TextStyle,radius:Dp,pad:PaddingValues,gap:Dp,innerGap:Dp,modifier:Modifier=Modifier){
 if(items.isEmpty())return
 LeftToRight{Row(modifier.clip(RoundedCornerShape(radius)).background(Color.Black.copy(alpha=0.55f)).padding(pad),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(gap)){
  items.forEach{item->
   Row(verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(innerGap)){
    BasicText(item.label,style=labelStyle.copy(color=kindColor(item.kind),fontWeight=FontWeight.Bold),maxLines=1,overflow=TextOverflow.Ellipsis)
    BasicText(item.value,style=valueStyle.copy(color=levelColor(item.level),fontWeight=FontWeight.SemiBold),maxLines=1,overflow=TextOverflow.Ellipsis)
   }
  }
 }}
}
