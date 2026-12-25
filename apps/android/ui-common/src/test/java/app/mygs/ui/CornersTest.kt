package app.mygs.ui

import androidx.compose.ui.geometry.Size
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Test

class CornersTest {
 private val tv=Density(2f)
 private val cover=Size(172f,258f)

 @Test fun artTakesItsCornerFromTheShortSide(){
  assertEquals(13.76f,ArtCorner.cornerPx(tv,cover),0.01f)
  assertEquals(15.84f,ArtCorner.cornerPx(tv,Size(352f,198f)),0.01f)
  assertEquals(20f,10.dp.cornerPx(tv,cover),0f)
 }

 /** The marker is no number: what a ring adds outside or takes off inside goes onto the pixels. */
 @Test fun ringsRoundAnArtCornerByItsPixels(){
  assertEquals(24.76f,ArtCorner.cornerPx(tv,cover)+with(tv){(RING_GAP+RING_WIDTH/2).toPx()},0.01f)
  assertEquals(10.76f,ArtCorner.cornerPx(tv,cover)-with(tv){3.dp.toPx()/2},0.01f)
 }
}
