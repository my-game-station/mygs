package app.mygs.phone.library

import org.junit.Assert.assertEquals
import org.junit.Test

class ShelfSlotTest {
 @Test fun the_slot_holds_the_first_cover_until_more_than_half_of_it_has_passed(){
  assertEquals(3,slotIndex(3,0,100,10))
  assertEquals(3,slotIndex(3,50,100,10))
  assertEquals(4,slotIndex(3,51,100,10))
  // The last cover stays in the slot; an empty shelf has slot 0.
  assertEquals(9,slotIndex(9,80,100,10))
  assertEquals(0,slotIndex(0,0,100,0))
 }
}
