package app.mygs.receiver.tv

import app.mygs.ui.MinimalScroll
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
class ShelfMenuScrollTest {
 @Test fun closingFromDetailsDoesNotScrollTheHeadOrTheFocusedItem(){
  var moves=10
  val menu=ShelfMenuScroll()
  val normal=MinimalScroll(28f)
  val details=menu.guard(normal){moves}
  assertEquals(-48f,details.calculateScrollDistance(-20f,44f,480f),0f)
  menu.open()
  moves++ // Moving focus inside the sheet still leaves the Shelf held.
  assertEquals(0f,details.calculateScrollDistance(-20f,44f,480f),0f)
  menu.close(moves)
  assertTrue(menu.holds(moves))
  assertEquals(0f,details.calculateScrollDistance(-20f,44f,480f),0f)
  moves++
  assertFalse(menu.holds(moves))
  assertEquals(-48f,details.calculateScrollDistance(-20f,44f,480f),0f)
 }

 @Test fun returningFocusToACoverDoesNotMoveItsSlot(){
  var moves=3
  val menu=ShelfMenuScroll()
  val covers=menu.guard(SlotSpec(100f,rtl=false)){moves}
  menu.open()
  assertEquals(0f,covers.calculateScrollDistance(124f,112f,800f),0f)
  menu.close(moves)
  assertEquals(0f,covers.calculateScrollDistance(124f,112f,800f),0f)
  moves++
  assertEquals(24f,covers.calculateScrollDistance(124f,112f,800f),0f)
 }

 @Test fun aNewPointerSelectionCanMoveTheShelfAfterClosing(){
  val menu=ShelfMenuScroll()
  menu.open()
  menu.close(3)
  assertTrue(menu.holds(3))
  menu.allowFocusScroll()
  assertFalse(menu.holds(3))
 }
}
