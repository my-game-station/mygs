package app.mygs.phone.library

import androidx.compose.ui.unit.dp
import app.mygs.ui.RING_ROOM
import org.junit.Assert.assertTrue
import org.junit.Test

class CoverRoomTest {
 @Test fun a_grown_ringed_cover_fits_the_room(){
  // Half the growth of a 2:3 cover plus the ring, on every side.
  for(w in listOf(80f,118f,200f))assertTrue("$w",coverRoom(w.dp).value>=w*1.5f*COVER_GROW/2+RING_ROOM.value)
 }
}
