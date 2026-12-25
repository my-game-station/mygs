package app.mygs.phone.library

import androidx.compose.foundation.gestures.snapping.SnapPosition
import androidx.compose.foundation.gestures.snapping.rememberSnapFlingBehavior
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.focusGroup
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import app.mygs.core.library.Shown
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.ui.Cue
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/**
 * Shelf: one row of covers along the bottom over the chosen game's art, with its name, facts and Play. The chosen
 * game is always the cover in the slot at the row's left; Left and Right (or a swipe, slow or flung, that snaps to a
 * cover) move the whole row like film, until the last cover reaches the slot. Each cover passing the slot ticks once.
 * A tap on the slot's cover opens its game page; a tap on another slides it into the slot.
 */
@Composable
fun ShelfLayout(app:PhoneApp,tiles:List<Shown>){
 if(tiles.isEmpty())return
 val row=app.libraryRow
 val scope=rememberCoroutineScope()
 val room=coverRoom(Phone.CoverWidth)
 // One cover and the gap after it: the snap's halfway point is half of this.
 val stridePx=with(LocalDensity.current){(Phone.CoverWidth+room).roundToPx()}
 val current by rememberUpdatedState(tiles)
 // Read only by the details and by each cover's own check: the slot moving does not recompose the whole shelf.
 val slot by remember{derivedStateOf{slotIndex(row.firstVisibleItemIndex,row.firstVisibleItemScrollOffset,stridePx,current.size)}}
 // Where Left and Right are taking the row; restarted from the slot once the row is still.
 val goal=remember{intArrayOf(-1)}
 val moving=remember{arrayOfNulls<Job>(1)}
 fun slide(to:Int){
  goal[0]=to
  moving[0]?.cancel()
  moving[0]=scope.launch{row.animateScrollToItem(to)}
 }
 // Back from a game page: its game in the slot again, scrolled there before a controller's focus is asked for.
 val start=remember{tiles.indexOfFirst{it.title.key==app.chosen}.let{if(it<0)slot else it}}
 val req=entryFocus(start){i->if(i!=slot)row.scrollToItem(i)}
 val rowFocused=remember{booleanArrayOf(false)}
 // Right is the next cover in a left-to-right language and the one before in a right-to-left one: the row is mirrored.
 val towardsEnd=if(androidx.compose.ui.platform.LocalLayoutDirection.current==androidx.compose.ui.unit.LayoutDirection.Rtl)-1 else 1
 LaunchedEffect(Unit){
  if(start!=slot)row.scrollToItem(start)
  var last=-1
  snapshotFlow{slot}.collect{i->
   val s=current.getOrNull(i)?:return@collect
   if(last>=0&&i!=last)app.cue(Cue.NAVIGATE)
   last=i
   app.chosen=s.title.key
   // A controller's focus stays on the slot: the cover now in it, once it is composed.
   if(rowFocused[0]){withFrameNanos{};runCatching{req.requestFocus()}}
  }
 }
 // About a screen past the row's end.
 CoversAhead(app,tiles,Phone.CoverWidth,12){row.layoutInfo.visibleItemsInfo.lastOrNull()?.index?:-1}
 BoxWithConstraints(Modifier.fillMaxSize()){
  // Room after the last cover so it can reach the slot.
  val end=(maxWidth-room-Phone.CoverWidth).coerceAtLeast(room)
  // A low screen: the name gives way, so Play stays clear of the covers.
  val low=maxHeight<300.dp
  ShelfDetails(app,{current[slot.coerceIn(0,current.lastIndex)]},Modifier.align(Alignment.TopStart).fillMaxWidth(0.5f).padding(top=if(low)8.dp else 12.dp,start=4.dp),if(low)36.dp else 56.dp)
  LazyRow(
   Modifier.align(Alignment.BottomStart).fillMaxWidth().haloBleed()
    .onFocusChanged{rowFocused[0]=it.hasFocus}
    // Entering the row from above lands on the slot, not on the nearest cover.
    .focusProperties{onEnter={if(requestedFocusDirection==FocusDirection.Up||requestedFocusDirection==FocusDirection.Down)runCatching{req.requestFocus()}}}
    .focusGroup()
    .onPreviewKeyEvent{e->
     val step=when(e.key){Key.DirectionRight->towardsEnd;Key.DirectionLeft->-towardsEnd;else->return@onPreviewKeyEvent false}
     if(e.type==KeyEventType.KeyDown){
      // The slot's own tick plays as the row moves, not a focus move's.
      app.lastMoveAt=0L
      val from=if(row.isScrollInProgress&&goal[0]>=0)goal[0] else slot
      val to=(from+step).coerceIn(0,tiles.lastIndex)
      if(to!=from)slide(to)
     }
     true
    },
   state=row,
   flingBehavior=rememberSnapFlingBehavior(row,SnapPosition.Start),
   contentPadding=PaddingValues(start=room+HALO_BLEED,top=room,bottom=room,end=end+HALO_BLEED),
   horizontalArrangement=Arrangement.spacedBy(room),
  ){
   itemsIndexed(tiles,key={_,s->s.title.key}){i,s->
    val inSlot by remember(i){derivedStateOf{i==slot}}
    Cover(app,s,Phone.CoverWidth,chosen=inSlot,modifier=if(inSlot)Modifier.focusRequester(req) else Modifier){if(inSlot)app.open(s) else slide(i)}
   }
  }
 }
}

/** The details of the cover in the slot; [chosen] is read here, so only this recomposes as the slot moves. */
@Composable
private fun ShelfDetails(app:PhoneApp,chosen:()->Shown,modifier:Modifier,name:Dp)=GameDetails(app,chosen(),modifier,name)

/**
 * The index of the cover in the shelf's slot: the first visible one until more than half of its [stridePx] (the cover
 * and the gap after it) has passed the slot, then the next; within [count].
 */
internal fun slotIndex(first:Int,offset:Int,stridePx:Int,count:Int):Int =
 if(count<=0)0 else (first+if(offset*2>stridePx)1 else 0).coerceIn(0,count-1)
