package app.mygs.receiver.tv

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import app.mygs.core.library.*
import app.mygs.ui.*

/** The library's game header and the selected copy's served hero, banner, menu and panel. */
@Composable
fun GameScreen(app:TvApp,key:String){
 val body=rememberGameBody(app,key)?:return Empty("This game is no longer on your hosts","Library"){app.nav.back()}
 val list=rememberLazyListState()
 val scope=rememberCoroutineScope()
 BoxWithConstraints(Modifier.fillMaxSize()){
  val columns=pageCardColumns(maxWidth)
  LazyColumn(
   Modifier.fillMaxSize(),state=list,contentPadding=PaddingValues(top=8.dp,bottom=24.dp),
   verticalArrangement=Arrangement.spacedBy(16.dp),
  ){
   // Back on the buttons from further down: show the whole header again.
   gameBodyItems(app,body,cover=true,armed=false,focusPrefix="game:$key",columns=columns){if(it)scope.launch{list.animateScrollToItem(0)}}
  }
  GameBodyLayers(app,body)
 }
}

/** The item a game page opens on: Wake for a sleeping host, else the main button, or More when nothing can play (never a Back button) or [held] leaves no button in Download's place. */
internal fun gameEntry(action:MainAction,wake:Boolean,held:JobActions?=null)=when{
 wake->"wake"
 action==MainAction.BACK||action==MainAction.INSTALL&&held!=null&&held.toggle==null&&!held.cancel->"more"
 else->"main"
}

/** A tag: [text] in [color], after [lead] (a mark or an icon) when given. */
@Composable
fun Chip(text:String,color:Color,lead:(@Composable ()->Unit)?=null){
 Row(Modifier.clip(RoundedCornerShape(Tv.ControlRadius)).background(Tv.Raised).padding(horizontal=10.dp,vertical=4.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(6.dp)){lead?.invoke();Txt(text,Tv.Caption.copy(color=color))}
}

/** The Variants list: one row per copy, the one that plays first on top; choosing one remembers it for Play. */
@Composable
fun ColumnScope.VariantRows(app:TvApp,title:Title,shown:Game,choose:(Game)->Unit){
 val model=app.model
 variantOrder(title.copies,model.playFirst,model::online).forEach{c->
  val online=model.online(c.hostId)
  val job=jobFor(c,model.jobs(c.hostId))
  val status=variantStatus(c,job,online)
  val current=c.hostId==shown.hostId&&c.id==shown.id
  PanelRow(listOf(variantLabel(c),model.host(c.hostId)?.name?:"Host").joinToString(" · "),ink=if(current)Tv.Accent else Tv.Foreground,onClick={choose(c)}){
   Txt(listOf(c.facts.version.takeIf{it.isNotEmpty()},status).filterNotNull().joinToString(" · "),Tv.Row.copy(color=if(c.isPlaying)Tv.Ok else Tv.Muted))
  }
 }
}

/** The game page's cover width: [TvActivity] decodes it before the page shows after a game. */
val GAME_COVER=220.dp
