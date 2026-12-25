package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RowWrapTest {
 @Test fun endOfRowGoesToNextRowStart()=assertEquals(6,rowWrap(5,18,6,true))
 @Test fun startOfRowGoesToPreviousRowEnd()=assertEquals(5,rowWrap(6,18,6,false))
 @Test fun middleOfRowIsNull(){assertNull(rowWrap(3,18,6,true));assertNull(rowWrap(3,18,6,false))}
 @Test fun lastTileStops()=assertNull(rowWrap(17,18,6,true))
 @Test fun firstTileStops()=assertNull(rowWrap(0,18,6,false))
 @Test fun shortLastRow(){assertEquals(12,rowWrap(11,14,6,true));assertNull(rowWrap(13,14,6,true))}
 @Test fun rightToLeftMirrors(){
  // On a right-to-left layout Left reads towards the row's end, so Left at the row's end wraps to the next row.
  assertFalse(towardsEnd(right=true,rightToLeft=true))
  assertTrue(towardsEnd(right=false,rightToLeft=true))
  assertTrue(towardsEnd(right=true,rightToLeft=false))
  assertEquals(6,rowWrap(5,18,6,towardsEnd(right=false,rightToLeft=true)))
 }
 @Test fun forwardScrollsTheNextRowJustIn(){
  // A row 0..300 with a 24 gap in a 0..320 viewport: the next row starts at 324, so 5 brings its top to 319.
  assertEquals(5,rowEdgeScroll(true,0,300,24,0,320))
  assertEquals(0,rowEdgeScroll(true,0,100,24,0,320))
 }
 @Test fun backwardScrollsThePreviousRowJustIn(){
  // A row at 10 with a 24 gap and the viewport from 0: the previous row ends at -14, so -15 brings its end to 1.
  assertEquals(-15,rowEdgeScroll(false,10,300,24,0,1000))
  assertEquals(0,rowEdgeScroll(false,-10,300,24,-56,1000))
 }
}
