package app.mygs.phone.devices

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mygs.phone.Phone
import app.mygs.phone.PhoneLook
import app.mygs.phone.library.HALO_BLEED
import app.mygs.phone.library.haloBleed
import app.mygs.phone.phoneFocus
import app.mygs.ui.MygsColors
import app.mygs.ui.BasicText
import app.mygs.ui.R
import app.mygs.ui.tr

/**
 * A card of the Devices page, a controller's or a device's: its drawing, its name, one line and one thing at its end,
 * the battery ([end], with a lightning mark while [charging]) or the dot of its state ([state]). One that is [away] stands back. [open] null: read only, but it
 * takes focus. [menu]: Y and Menu on a controller open it too.
 */
class ShelfCard(val key:String,val name:String,val line:String,val end:String?=null,val low:Boolean=false,val charging:Boolean=false,val state:String?=null,
 val away:Boolean=false,val menu:Boolean=false,val open:(()->Unit)?=null,val art:@Composable (Modifier)->Unit)

private val CARD=158.dp
private val CARD_H=140.dp

/** A row of [cards] a finger swipes, to the edges of the screen, with room for a card's halo. */
@Composable
internal fun Shelf(title:String,cards:List<ShelfCard>,focus:(String)->FocusRequester){
 Column{
  BasicText(title,Modifier.padding(start=4.dp),style=Phone.ScreenTitle,maxLines=1,overflow=TextOverflow.Ellipsis)
  Row(Modifier.haloBleed().horizontalScroll(rememberScrollState()).padding(horizontal=HALO_BLEED,vertical=8.dp),horizontalArrangement=Arrangement.spacedBy(12.dp)){
   cards.forEach{c->key(c.key){Card(c,Modifier.focusRequester(focus(c.key)))}}
  }
 }
}

@Composable
private fun Card(c:ShelfCard,modifier:Modifier){
 val open=c.open
 val menu=if(c.menu&&open!=null)Modifier.onKeyEvent{if(it.key!=Key.ButtonY&&it.key!=Key.Menu)false else {if(it.type==KeyEventType.KeyUp)open();true}} else Modifier
 Column(modifier.then(menu).size(CARD,CARD_H).phoneFocus(open,Phone.CardRadius,look=PhoneLook.LIFT).clip(RoundedCornerShape(Phone.CardRadius)).background(MygsColors.Surface)
  .semantics(mergeDescendants=true){}.alpha(if(c.away)AWAY else 1f).padding(10.dp)){
  Box(Modifier.fillMaxWidth().weight(1f).padding(bottom=6.dp),contentAlignment=Alignment.Center){c.art(Modifier.fillMaxSize())}
  BasicText(c.name,style=Phone.Caption.copy(color=MygsColors.Foreground,fontWeight=FontWeight.SemiBold),maxLines=1,overflow=TextOverflow.Ellipsis)
  Row(Modifier.fillMaxWidth().padding(top=2.dp),verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){
   BasicText(c.line,Modifier.weight(1f),style=Phone.Hint,maxLines=1,overflow=TextOverflow.Ellipsis)
   if(c.charging)Image(painterResource(R.drawable.ic_zap),tr("Charging"),Modifier.size(10.dp),colorFilter=ColorFilter.tint(MygsColors.Ok))
   c.end?.let{BasicText(it,style=Phone.Hint.copy(color=if(c.low)MygsColors.Warn else MygsColors.Muted,fontWeight=FontWeight.SemiBold))}
   c.state?.let{s->Box(Modifier.semantics{contentDescription=tr(s)}.size(8.dp).clip(CircleShape).background(stateColor(s)))}
  }
 }
}
/** How strong a card of a device that is away is drawn, as on the PC. */
private const val AWAY=0.55f

internal fun stateColor(s:String):Color=when(s){"Online"->MygsColors.Ok;"Checking"->MygsColors.Warn;"Removed"->MygsColors.Danger;else->MygsColors.Muted}
