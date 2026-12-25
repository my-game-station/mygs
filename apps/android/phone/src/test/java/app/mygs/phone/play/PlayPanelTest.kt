package app.mygs.phone.play

import app.mygs.core.panel.Applies
import app.mygs.core.panel.PlayRow
import app.mygs.core.panel.PlayTab
import app.mygs.core.panel.RestartWords
import app.mygs.core.settings.RowSpec
import app.mygs.core.settings.SettingInfo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The phone panel's own steps: tab order, the reopened tab, the Advanced split and the close prompt. */
class PlayPanelTest {
 private fun row(key:String,title:String,advanced:Boolean=false)=PlayRow(RowSpec.Toggle(key,SettingInfo(title,""),false){},Applies.RESTART,advanced)
 private val rows=listOf(row("picture:resolution","Resolution"),row("picture:hdr","HDR"),row("streaming:chroma","Chroma",true),row("streaming:video_decoder","Video decoder",true))

 @Test fun the_handle_matches_the_sheet_from_touch_down() {
  assertTrue(handleUsesSheetBackground(pressed = true, open = false, sheetVisible = false))
 }

 @Test fun the_handle_matches_the_open_or_partly_visible_sheet_after_release() {
  assertTrue(handleUsesSheetBackground(pressed = false, open = true, sheetVisible = false))
  assertTrue(handleUsesSheetBackground(pressed = false, open = false, sheetVisible = true))
 }

 @Test fun the_handle_rests_when_released_and_fully_closed() {
  assertFalse(handleUsesSheetBackground(pressed = false, open = false, sheetVisible = false))
 }

 @Test fun a_slow_drag_opens_only_past_half_the_sheet_width() {
  for (edge in PanelEdge.entries) {
   assertFalse(panelSnapsOpen(199f, 400f, -10f, 125f, edge))
   assertFalse(panelSnapsOpen(200f, 400f, 0f, 125f, edge))
   assertTrue(panelSnapsOpen(200.25f, 400f, 10f, 125f, edge))
  }
 }

 @Test fun a_fling_in_either_direction_takes_precedence_over_distance() {
  assertTrue(panelSnapsOpen(40f, 400f, -125f, 125f, PanelEdge.Right))
  assertFalse(panelSnapsOpen(360f, 400f, 125f, 125f, PanelEdge.Right))
  assertTrue(panelSnapsOpen(40f, 400f, 125f, 125f, PanelEdge.Left))
  assertFalse(panelSnapsOpen(360f, 400f, -125f, 125f, PanelEdge.Left))
 }

 @Test fun the_rail_keeps_controls_first_and_leave_last_and_the_panel_never_reopens_on_leave(){
  assertEquals(PlayTab.order(phone=true),PanelPage.entries.map{it.tab})
  assertEquals(listOf("Controls","Picture","Stream","Sound","Info","Leave"),PanelPage.entries.map{it.label})
  assertEquals(PanelPage.SOUND,PanelPage.reopen(PanelPage.SOUND))
  assertEquals(PanelPage.CONTROLS,PanelPage.reopen(PanelPage.LEAVE))
 }

 @Test fun the_main_list_holds_the_main_rows_and_the_advanced_page_the_rest(){
  assertEquals(listOf("picture:resolution","picture:hdr"),pageRows(rows,advanced=false).map{it.key})
  assertEquals(listOf("streaming:chroma","streaming:video_decoder"),pageRows(rows,advanced=true).map{it.key})
 }

 @Test fun the_prompt_names_the_changed_rows_on_one_line_and_shows_only_with_one(){
  assertNull(restartLines(emptyList()))
  assertEquals(listOf("Resolution · HDR","Unsaved progress may be lost."),restartLines(rows.take(2)))
  assertEquals(RestartWords.WARNING,restartLines(rows.take(1))!!.last())
  assertEquals("Restart the game?",LeaveAsk.RESTART.question);assertEquals("Close the game?",LeaveAsk.CLOSE.question)
 }
 // Microphone asks for the permission when it is switched on, in Settings or the overlay, and never at Play.
 @Test fun microphone_asks_for_the_permission_when_switched_on_and_not_at_play(){
  val text=java.io.File("src/main/java/app/mygs/phone/PhoneActivity.kt").readText()
  assertTrue(Regex("""snapshotFlow\{settings\.microphone\}\.drop\(1\)[^\n]*askMicrophone\(\)""").containsMatchIn(text))
  assertEquals(1,Regex("RECORD_AUDIO\\),").findAll(text).count())
  // A game's own Microphone, in the overlay and in More, asks through the same function.
  for(f in listOf("src/main/java/app/mygs/phone/play/PlayPanel.kt","src/main/java/app/mygs/phone/game/GamePanelSheet.kt"))assertTrue(f,java.io.File(f).readText().contains("microphone={if(it)app.askMicrophone()}"))
 }
}
