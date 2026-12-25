package app.mygs.receiver.tv

import app.mygs.receiver.R
import org.junit.Assert.*
import org.junit.Test

class PadHintTest {
 @Test fun detectedFamiliesUseTheMatchingGlyphs(){
  val families=mapOf(
   "xbox_series" to PadIcons.XBOX,"xbox_one" to PadIcons.XBOX,"xbox_360" to PadIcons.XBOX,"generic" to PadIcons.XBOX,
   "dualsense" to PadIcons.PS5,"dualsense_edge" to PadIcons.PS5,"dualshock4" to PadIcons.PS4,
   "switch_pro" to PadIcons.SWITCH,"steam" to PadIcons.STEAM,"steam_deck" to PadIcons.STEAM_DECK,
  )
  for((family,set) in families)assertEquals(family,set,padIcons(family))
  assertNull(padIcons(null))
  assertEquals("steam_deck",padPromptFamily("steam",0x1205,""))
  assertEquals("steam_deck",padPromptFamily("steam",0,"Steam Deck Controller"))
  assertEquals("steam",padPromptFamily("steam",0x1102,"Steam Controller"))
 }

 @Test fun physicalPositionsAndShouldersHaveRealDrawables(){
  assertEquals(R.drawable.pad_xbox_a,PadIcons.XBOX.icon(PadKey.A))
  assertEquals(R.drawable.pad_ps_l2,PadIcons.PS5.icon(PadKey.L2))
  assertEquals(R.drawable.pad_ps4_select,PadIcons.PS4.icon(PadKey.SELECT))
  assertEquals(R.drawable.pad_switch_a,PadIcons.SWITCH.icon(PadKey.A)) // The south glyph contains B.
  assertEquals(R.drawable.pad_deck_rb,PadIcons.STEAM_DECK.icon(PadKey.RB))
  assertEquals(R.drawable.pad_steam_rb,PadIcons.STEAM.icon(PadKey.RB))
  for(set in PadIcons.entries){
   for(key in PadKey.entries.takeWhile{it!=PadKey.GUIDE})assertNotNull("$set $key",set.icon(key))
   assertNull(set.icon(PadKey.GUIDE))
  }
 }
}
