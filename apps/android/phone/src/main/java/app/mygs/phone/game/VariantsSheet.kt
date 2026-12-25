package app.mygs.phone.game

import app.mygs.phone.sheetScroll
import app.mygs.phone.EntryFocus
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.mygs.core.library.*
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.phone.RightSheet
import app.mygs.phone.SheetRow
import app.mygs.ui.MygsColors
import app.mygs.ui.Cue
import app.mygs.phone.SheetTitle

/** Variants: one row per copy, the one that plays first on top; choosing one remembers it for Play. */
@Composable
fun VariantsSheet(app:PhoneApp,title:Title,shown:Game,choose:(Game)->Unit){
 val model=app.model
 // Focus opens on the copy the page shows.
 val first=remember{FocusRequester()}
 EntryFocus(first,sheet=true,always=true)
 RightSheet({app.nav.gameSheet=null},340.dp,"Variants"){
  Column(Modifier.fillMaxSize().sheetScroll(rememberScrollState()).padding(12.dp),verticalArrangement=Arrangement.spacedBy(2.dp)){
   SheetTitle("Variants",Modifier.padding(start=8.dp,bottom=4.dp))
   val copies=variantOrder(title.copies,model.playFirst,model::online)
   // The shown copy, else the first row holds the entry focus.
   val at=copies.indexOfFirst{it.hostId==shown.hostId&&it.id==shown.id}.coerceAtLeast(0)
   copies.forEachIndexed{i,c->
    val online=model.online(c.hostId)
    val status=variantStatus(c,jobFor(c,model.jobs(c.hostId)),online)
    val current=c.hostId==shown.hostId&&c.id==shown.id
    SheetRow(listOf(variantLabel(c),model.host(c.hostId)?.name?:"Host").joinToString(" · "),{choose(c)},
     if(i==at)Modifier.focusRequester(first) else Modifier,ink=if(current)MygsColors.Accent else MygsColors.Foreground){
     BasicText(listOfNotNull(c.facts.version.takeIf{it.isNotEmpty()},status).joinToString(" · "),Modifier.widthIn(max=130.dp),
      style=Phone.Caption.copy(color=if(c.isPlaying)MygsColors.Ok else MygsColors.Muted),maxLines=1,overflow=TextOverflow.Ellipsis)
    }
   }
  }
 }
}
