package app.mygs.receiver.tv

import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.layoutId
import androidx.compose.ui.unit.Dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest

internal class ShelfHeadSlot(val body:State<GameBodyState?>)

internal fun shelfWarmKey(enabled:Boolean,header:Boolean,zone:ShelfZone,selected:String,settled:String):String?=when{
 !enabled||zone!=ShelfZone.COVER->null
 !header->settled
 else->selected.takeUnless{it==settled}
}

@Composable
internal fun rememberShelfWarmKey(enabled:Boolean,header:State<Boolean>,selected:State<String>,settled:State<String>,zone:State<ShelfZone>):String?{
 val warm=remember{mutableStateOf<String?>(null)}
 LaunchedEffect(enabled,header,selected,settled,zone){
  snapshotFlow{shelfWarmKey(enabled,header.value,zone.value,selected.value,settled.value)}.collectLatest{next->
   warm.value=null
   if(next!=null){
    // Skip covers passed by a repeating key and let row exit finish before preparing the Apps return.
    if(header.value)delay(50) else withFrameNanos{}
    warm.value=next
   }
  }
 }
 return warm.value.takeIf{enabled}
}

internal enum class ShelfHeadPart{TITLE,TAGS,BUTTONS}

internal suspend fun stageShelfHead(frame:suspend()->Unit,show:(ShelfHeadPart)->Unit){
 for(part in ShelfHeadPart.entries){frame();show(part)}
}

/** The incoming head is measured at the live width. Only the live head is placed and can take focus. */
@Composable
internal fun ShelfWarmHead(app:TvApp,active:State<ShelfHeadSlot?>,warm:State<ShelfHeadSlot?>,morph:ShelfMorph,area:Dp,enter:FocusRequester,onButtons:(Boolean)->Unit){
 val shown=active.value
 val incoming=warm.value
 Layout(content={
  for(slot in listOfNotNull(shown,incoming))key(slot){ShelfHead(app,slot,active,morph,area,enter,onButtons)}
 }){items,constraints->
  val live=active.value
  var head:androidx.compose.ui.layout.Placeable?=null
  for(item in items){
   val measured=item.measure(constraints)
   if(item.layoutId===live)head=measured
  }
  layout(head?.width?:constraints.minWidth,head?.height?:constraints.minHeight){head?.placeRelative(0,0)}
 }
}

@Composable
private fun ShelfHead(app:TvApp,slot:ShelfHeadSlot,active:State<ShelfHeadSlot?>,morph:ShelfMorph,area:Dp,enter:FocusRequester,onButtons:(Boolean)->Unit){
 val body=slot.body.value?:return
 val live=remember(slot,active){{active.value===slot}}
 val staged=remember{mutableIntStateOf(-1)}
 LaunchedEffect(Unit){stageShelfHead({withFrameNanos{}}){staged.intValue=it.ordinal}}
 val ready=remember(live,staged){ShelfHeadPart.entries.map{part->derivedStateOf{live()||staged.intValue>=part.ordinal}}}
 Box(Modifier.layoutId(slot)){ShelfGameHead(app,body,false,"shelf",morph,area,enter,onButtons,live,ready)}
}
