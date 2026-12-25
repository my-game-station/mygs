package app.mygs.receiver.tv

import androidx.compose.ui.unit.Constraints
import org.junit.Assert.assertEquals
import org.junit.Test

class BarLayerTest {
 /** The bar's cached layer clips: it must reach past the bar's sides (the LB hint) and below it (hints, the date). */
 @Test fun theBarsLayerReachesPastItsRoom() {
  val c=spilled(Constraints.fixedWidth(1872).copy(maxHeight=900),24,16)
  assertEquals(1920,c.minWidth);assertEquals(1920,c.maxWidth)
  assertEquals(0,c.minHeight);assertEquals(916,c.maxHeight)
  // An unbounded side stays unbounded.
  val u=spilled(Constraints(),24,16)
  assertEquals(Constraints.Infinity,u.maxWidth);assertEquals(Constraints.Infinity,u.maxHeight);assertEquals(48,u.minWidth)
 }
}
