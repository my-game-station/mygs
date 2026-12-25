package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Test
import app.mygs.ui.GLOW_LIGHTEN
import app.mygs.ui.glowInk

class TileTintTest {
 @Test fun averageOfOpaquePixelsDarkened(){
  // Two opaque reds and a transparent pixel: the transparent one does not count.
  val px=intArrayOf(0xFFFF0000.toInt(),0xFFFF0000.toInt(),0x00FFFFFF)
  assertEquals(0xFF4C0000.toInt(),iconTint(px))
 }

 @Test fun noOpaquePixelsFallsBackToNull(){
  assertEquals(null,iconTint(intArrayOf(0x00000000,0x10FFFFFF)))
 }
 @Test fun haloTakesTheCardsOwnColourMadeVividAndLight(){
  // A dark red average becomes full red, lightened: red stays strongest, the others rise to the lightening alone.
  val px=intArrayOf(0xFF800000.toInt(),0xFF800000.toInt(),0x00FFFFFF)
  val ink=glowInk(px)!!
  assertEquals(255,ink shr 16 and 255)
  assertEquals((255*GLOW_LIGHTEN).toInt(),ink shr 8 and 255)
  assertEquals((255*GLOW_LIGHTEN).toInt(),ink and 255)
 }

 @Test fun greyOrEmptyPicturesKeepTheWhiteHalo(){
  assertEquals(null,glowInk(intArrayOf(0xFF202020.toInt(),0xFFE0E0E0.toInt())))
  assertEquals(null,glowInk(intArrayOf(0x00FF0000)))
  assertEquals(null,glowInk(intArrayOf(0xFF000000.toInt())))
 }
}
