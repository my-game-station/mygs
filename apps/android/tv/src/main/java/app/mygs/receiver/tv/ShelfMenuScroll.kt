package app.mygs.receiver.tv

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.gestures.BringIntoViewSpec

/**
 * The menu's focus handoff is not navigation on the Shelf. Both lists leave their scroll positions
 * alone until the next direction press, including a focus restore requested after the sheet leaves.
 */
@OptIn(ExperimentalFoundationApi::class)
internal class ShelfMenuScroll {
 private var open=false
 private var closedAt:Int?=null

 fun open(){open=true;closedAt=null}
 fun close(moves:Int){open=false;closedAt=moves}
 fun allowFocusScroll(){closedAt=null}
 fun holds(moves:Int)=open||closedAt==moves

 fun guard(base:BringIntoViewSpec,moves:()->Int):BringIntoViewSpec=object:BringIntoViewSpec{
  override fun calculateScrollDistance(offset:Float,size:Float,containerSize:Float)=
   if(holds(moves()))0f else base.calculateScrollDistance(offset,size,containerSize)
 }
}
