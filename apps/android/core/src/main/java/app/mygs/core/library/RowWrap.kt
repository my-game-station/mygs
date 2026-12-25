package app.mygs.core.library

/**
 * Row wrap in a game grid of [count] tiles, [columns] a row: the tile a move from [index] at a row's edge goes to (the
 * next row's first tile towards the end, the previous row's last tile towards the start), or null when the move stays
 * in its row or there is no tile to wrap to (the first and last game stop).
 */
fun rowWrap(index:Int,count:Int,columns:Int,towardsEnd:Boolean):Int? =
 if(towardsEnd)(index+1).takeIf{index%columns==columns-1&&it<count}
 else (index-1).takeIf{index%columns==0&&it>=0}

/** Whether a Right ([right]) or Left key moves towards a row's end: reading order, so right-to-left mirrors it. */
fun towardsEnd(right:Boolean,rightToLeft:Boolean)=right!=rightToLeft

/**
 * How far to scroll a game grid so a wrap target's row, off screen, just enters past the viewport edge beside the row
 * it is left from ([fromTop] and [fromHeight] of that row, rows [gap] apart, viewport [viewStart] to [viewEnd]):
 * [forward] towards the next row. The focus move then eases the row the rest of the way in, as any move does.
 */
fun rowEdgeScroll(forward:Boolean,fromTop:Int,fromHeight:Int,gap:Int,viewStart:Int,viewEnd:Int):Int =
 if(forward)(fromTop+fromHeight+gap-viewEnd+1).coerceAtLeast(0) else (fromTop-gap-viewStart-1).coerceAtMost(0)
