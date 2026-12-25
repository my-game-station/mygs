package app.mygs.receiver.tv

import androidx.compose.ui.geometry.Rect
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RefocusAfterLossTest {
 private fun tile(x:Float,y:Float=0f)=Rect(x,y,x+300f,y+170f)

 @Test fun removingAnItemMovesToTheNextOne(){
  val spots=listOf("a" to tile(0f),"c" to tile(640f),"games" to tile(320f,400f))
  assertEquals("c",neighbourAfterLoss(tile(320f),spots))
 }

 @Test fun removingTheLastItemMovesToTheOneBefore(){
  assertEquals("b",neighbourAfterLoss(tile(640f),listOf("a" to tile(0f),"b" to tile(320f),"games" to tile(640f,400f))))
 }

 @Test fun aColumnMovesToTheItemBelowThenAbove(){
  val row={y:Float->Rect(0f,y,800f,y+100f)}
  assertEquals("below",neighbourAfterLoss(row(120f),listOf("above" to row(0f),"below" to row(240f))))
  assertEquals("above",neighbourAfterLoss(row(240f),listOf("above" to row(0f),"other" to row(120f).translate(900f,0f))))
 }

 @Test fun nothingLeftGivesNothing(){assertNull(neighbourAfterLoss<String>(tile(0f),emptyList()))}
}
