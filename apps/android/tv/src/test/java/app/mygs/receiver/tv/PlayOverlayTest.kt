package app.mygs.receiver.tv

import app.mygs.core.panel.*
import app.mygs.core.settings.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The TV overlay's own steps: tabs, the Advanced page, Back, the reopened tab and the close prompt. */
class PlayOverlayTest {
 private fun row(key:String,advanced:Boolean=false)=PlayRow(RowSpec.Toggle(key,SettingInfo(key.replaceFirstChar{it.uppercase()},""),false){},Applies.NOW,advanced)
 private val rows=listOf(row("resolution"),row("hdr"),row("chroma",true),row("decoder",true))

 @Test fun the_rail_runs_picture_to_leave_and_the_shoulders_go_round(){
  assertEquals(listOf(PlayTab.PICTURE,PlayTab.STREAM,PlayTab.SOUND,PlayTab.CONTROLS,PlayTab.INFO,PlayTab.LEAVE),OverlayPlace.ORDER)
  val p=OverlayPlace(PlayTab.PICTURE)
  p.step(-1);assertEquals(PlayTab.LEAVE,p.tab)
  p.step(1);p.step(1);assertEquals(PlayTab.STREAM,p.tab)
 }

 @Test fun the_main_page_holds_the_main_rows_and_the_advanced_page_the_rest(){
  val p=OverlayPlace(PlayTab.PICTURE)
  assertEquals(listOf("resolution","hdr"),p.rows(rows).map{it.key})
  p.openAdvanced()
  assertEquals(listOf("chroma","decoder"),p.rows(rows).map{it.key})
 }

 @Test fun back_leaves_the_advanced_page_for_its_row_before_the_overlay_closes(){
  val p=OverlayPlace(PlayTab.STREAM)
  // On a main page Back is the overlay's: it closes.
  assertFalse(p.back());assertFalse(p.toAdvancedRow)
  p.openAdvanced();assertFalse(p.toAdvancedRow)
  assertTrue(p.back())
  assertFalse(p.advanced);assertTrue(p.toAdvancedRow);assertEquals(PlayTab.STREAM,p.tab)
  assertFalse(p.back())
  // A tab switch from the Advanced page lands on the next tab's main page and its first row.
  p.openAdvanced();p.step(1)
  assertFalse(p.advanced);assertFalse(p.toAdvancedRow);assertEquals(PlayTab.SOUND,p.tab)
 }

 @Test fun the_overlay_reopens_on_the_last_tab_but_never_on_leave(){
  assertEquals(PlayTab.SOUND,OverlayPlace.reopen(PlayTab.SOUND))
  assertEquals(PlayTab.PICTURE,OverlayPlace.reopen(PlayTab.LEAVE))
  // Each opening starts on the tab's main page.
  assertFalse(OverlayPlace(OverlayPlace.reopen(PlayTab.INFO)).advanced)
 }

 @Test fun the_prompt_names_the_pending_rows_on_one_line_and_shows_only_with_one(){
  assertNull(OverlayPlace.prompt(emptyList()))
  assertEquals(listOf("Resolution","Hdr"),OverlayPlace.prompt(rows.take(2)))
  assertEquals("Restart game to apply?",RestartWords.TITLE);assertEquals("Later",RestartWords.LATER)
 }
 // Microphone asks for the permission when it is switched on, in Settings or the overlay, and never at Play.
 @Test fun microphone_asks_for_the_permission_when_switched_on_and_not_at_play(){
  val text=java.io.File("src/main/java/app/mygs/receiver/tv/TvActivity.kt").readText()
  assertTrue(Regex("""snapshotFlow\{settings\.microphone\}\.drop\(1\)[^\n]*askMicrophone\(\)""").containsMatchIn(text))
  assertEquals(1,Regex("RECORD_AUDIO\\),").findAll(text).count())
  // A game's own Microphone, in the overlay and in More, asks through the same function.
  for(f in listOf("src/main/java/app/mygs/receiver/tv/PlayOverlay.kt","src/main/java/app/mygs/receiver/tv/GamePanelTabs.kt"))assertTrue(f,java.io.File(f).readText().contains("microphone={if(it)app.askMicrophone()}"))
 }
 // Each tab is one flat list: the host's own Picture items join it without their section's heading.
 @Test fun the_hosts_overlay_items_join_the_list_without_a_heading(){
  val text=java.io.File("src/main/java/app/mygs/receiver/tv/PlayOverlay.kt").readText()
  assertTrue(text.contains("sectionsFor(\"overlay\")"));assertFalse(text.contains("section.title"))
 }
}
