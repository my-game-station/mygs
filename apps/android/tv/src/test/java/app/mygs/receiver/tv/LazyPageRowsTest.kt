package app.mygs.receiver.tv

import app.mygs.core.panel.parsePage
import app.mygs.ui.pageCardLine
import app.mygs.ui.pageCardLineCount
import org.junit.Assert.*
import org.junit.Test

class LazyPageRowsTest {
 @Test fun pageRowsAreParsedOnceWithDistinctKeysForRepeatedIds(){
  val rows=parsePage("""{"sections":[{"id":"s","surface":"banner","items":[{"id":"r","kind":"rows","label":"Copies","rows":[
   {"id":"same","label":"First","value":"Ready"},{"id":"same","label":"Second","value":"Offline"},{"label":"Third","value":3}
  ]}]}]}""").sections.single().items.single()
  assertEquals(listOf("Ready","Offline","3"),rows.values.map{it.value})
  assertEquals(3,rows.values.map{it.key}.toSet().size)
  assertSame(rows.values,rows.copy(disabledReason="Offline").values)
 }

 @Test fun cardsFormKeyedLinesAndKeepHiddenTrophiesPrivate(){
  val cards=parsePage("""{"sections":[{"id":"s","surface":"banner","items":[{"id":"c","kind":"cards","label":"Trophies","cards":[
   {"id":"a","hidden":true,"label":"Secret","image":"secret.png","description":"Secret text"},
   {"id":"b","hidden":true,"unlocked":true,"label":"Earned","image":"earned.png","unlocked_at":"2026-12-06T00:00:00Z"},
   {"id":"c","label":"Next","percent":44.7}
  ]}]}]}""").sections.single().items.single().cards
  val lines=List(pageCardLineCount(cards.size,2)){pageCardLine(cards,2,it)}
  assertEquals(listOf(2,1),lines.map{it.size})
  assertEquals(listOf(cards[0].key,cards[2].key),lines.map{it.first().key})
  assertEquals("Hidden card",cards[0].label)
  assertNull(cards[0].image)
  assertNull(cards[0].description)
  assertEquals("earned.png",cards[1].image)
  assertEquals("2026-12-06",cards[1].detail)
  assertEquals("Locked · 45%",cards[2].detail)
 }
}
