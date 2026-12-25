package app.mygs.ui

import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import app.mygs.core.library.rowEdgeScroll
import app.mygs.core.library.rowWrap
import app.mygs.core.library.towardsEnd

/**
 * Right and Left at a game grid's row edge go on to the next or previous row (tile [index] of [count], [columns] a row):
 * [go] moves focus to the target. [end] false leaves the move towards the row's end to the focus search (Grid with
 * details reaches its details that way). Any other key or move is not consumed.
 */
fun Modifier.wrapRows(index:Int,count:Int,columns:Int,end:Boolean=true,go:(Int)->Unit):Modifier=onPreviewKeyEvent{
 if(it.type!=KeyEventType.KeyDown||(it.key!=Key.DirectionRight&&it.key!=Key.DirectionLeft))return@onPreviewKeyEvent false
 val forward=towardsEnd(it.key==Key.DirectionRight,Strings.rightToLeft)
 val target=if(forward&&!end)null else rowWrap(index,count,columns,forward)
 if(target==null)false else {go(target);true}
}

/**
 * Before a wrap from tile [from] focuses tile [to]: when [to]'s row is off screen, scrolls it just in past the edge
 * beside [from]'s row so it is composed, and the focus move's own scroll eases it the rest of the way (one eased scroll,
 * only as far as needed). A [from] off screen falls back to [LazyGridState.scrollToItem].
 */
suspend fun LazyGridState.edgeInRow(from:Int,to:Int){
 val info=layoutInfo
 if(info.visibleItemsInfo.any{it.index==to})return
 val row=info.visibleItemsInfo.firstOrNull{it.index==from}?:return scrollToItem(to)
 scrollBy(rowEdgeScroll(to>from,row.offset.y,row.size.height,info.mainAxisItemSpacing,info.viewportStartOffset,info.viewportEndOffset).toFloat())
}
