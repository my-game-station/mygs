package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Test

class SourceNameTest {
 @Test fun epicReadsAsEpicGamesWhicheverIdTheHostUses(){
  assertEquals("Epic Games",sourceName("epic"))
  assertEquals("Epic Games",sourceName("epicgames"))
  assertEquals("Steam",sourceName("steam"))
  assertEquals("PS5",sourceName("ps5"))
 }
}
