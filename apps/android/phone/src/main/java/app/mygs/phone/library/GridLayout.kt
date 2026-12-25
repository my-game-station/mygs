package app.mygs.phone.library

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.requiredWidth
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalInputModeManager
import app.mygs.phone.EntryFocus
import app.mygs.phone.tryFocus
import app.mygs.phone.LocalBottomRoom
import kotlinx.coroutines.launch
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mygs.core.library.Shown
import app.mygs.phone.PhoneApp
import app.mygs.phone.focusKey
import app.mygs.ui.RING_ROOM
import androidx.compose.ui.focus.focusRequester
import app.mygs.ui.edgeInRow
import app.mygs.ui.wrapRows

private val UP_EDGE=4.dp
private val UP_GAP=12.dp
/** Upright: three covers side by side on a phone, more on a tablet. */
internal fun uprightColumns(width:Dp)=(width.value/130).toInt().coerceAtLeast(3)

/** The Library upright: covers side by side, scrolling down. */
@Composable
fun GridLayout(app:PhoneApp,tiles:List<Shown>){
 BoxWithConstraints(Modifier.fillMaxSize()){
  val columns=uprightColumns(maxWidth)
  // The covers begin under the page's name and stand close: the edges have the screen's own margin for a grown one.
  val w=(maxWidth-UP_EDGE*2-UP_GAP*(columns-1))/columns
  // The remembered cover: the last focused or opened one.
  CoverGrid(app,tiles,columns,w,Modifier.align(Alignment.TopCenter).fillMaxHeight(),focus=app.chosen.ifEmpty{app.nav.lastOpened})
 }
}

/**
 * [columns] covers [w] wide a row, kept in [PhoneApp.libraryGrid]. A controller enters on [focus] ([focusKey]), on
 * opening and by the root rule; Up from the first row goes to the Filter chip, and Down from there comes back to
 * the cover, as the TV's Library. Right and Left at a row's edge go on to the next or previous row.
 */
@Composable
private fun CoverGrid(app:PhoneApp,tiles:List<Shown>,columns:Int,w:Dp,modifier:Modifier,focus:String){
 val room=UP_GAP
 val keys=tiles.map{it.title.key}
 val grid=app.libraryGrid
 val covers=remember{HashMap<String,FocusRequester>()}
 fun cover(k:String)=covers.getOrPut(k){FocusRequester()}
 val keyboard=LocalInputModeManager.current.inputMode==InputMode.Keyboard
 LaunchedEffect(Unit){val i=keys.indexOf(focusKey(keys,focus));if(keyboard&&i>=0&&grid.layoutInfo.visibleItemsInfo.none{it.index==i})grid.scrollToItem(i)}
 val now by rememberUpdatedState(keys to focus)
 EntryFocus{val (k,f)=now;focusKey(k,f)?.let{cover(it).tryFocus()}==true}
 val scope=rememberCoroutineScope()
 // Two rows past the screen.
 CoversAhead(app,tiles,w,columns*2){grid.layoutInfo.visibleItemsInfo.lastOrNull()?.index?:-1}
 LazyVerticalGrid(GridCells.Fixed(columns),modifier.requiredWidth(w*columns+room*(columns+1)).haloBleed().fadeTop(RING_ROOM),state=app.libraryGrid,
  contentPadding=PaddingValues(room+HALO_BLEED,room,room+HALO_BLEED,room+LocalBottomRoom.current),horizontalArrangement=Arrangement.spacedBy(room),verticalArrangement=Arrangement.spacedBy(room)){
  itemsIndexed(tiles,key={_,s->s.title.key}){i,s->
   val up=if(i>=columns)Modifier else Modifier.onPreviewKeyEvent{
    if(it.key!=Key.DirectionUp)false else {if(it.type==KeyEventType.KeyDown){app.lastMoveAt=android.os.SystemClock.uptimeMillis();scope.launch{grid.scrollToItem(0)};app.filterChip.tryFocus()};true}
   }
   val wrap=Modifier.wrapRows(i,tiles.size,columns){t->
    // A target off screen is brought just in first so it can take focus; the focus move eases it the rest of the way.
    scope.launch{grid.edgeInRow(i,t);cover(keys[t]).tryFocus()}
   }
   Cover(app,s,w,modifier=Modifier.focusRequester(cover(s.title.key)).then(up).then(wrap),onFocus={app.chosen=s.title.key}){app.chosen=s.title.key;app.open(s)}
  }
 }
}
