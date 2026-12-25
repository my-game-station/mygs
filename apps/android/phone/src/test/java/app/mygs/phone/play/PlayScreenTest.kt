package app.mygs.phone.play

import org.junit.Assert.*
import org.junit.Test
import app.mygs.ui.TextEntry

/** Source checks for what only a device can show: the screen is Compose and a SurfaceView. */
class PlayScreenTest {
 private val screen=java.io.File("src/main/java/app/mygs/phone/play/PlayScreen.kt").readText()

 @Test fun a_live_change_says_reconnecting_as_on_the_tv() {
  assertTrue(screen.contains("if(player.reconnecting)Row(Modifier.align(Alignment.Center)"))
  assertTrue(screen.contains("BasicText(\"Reconnecting\",style=Phone.Row)"))
 }
 @Test fun each_new_surface_gets_the_frame_rate_vote_again() {
  val created=screen.substringAfter("override fun surfaceCreated(h:SurfaceHolder){").substringBefore("override fun surfaceChanged")
  assertTrue(created.contains("PlayingDisplayProbe.matchRefresh(activity,h.surface,f.fps,app.playSettings,f.fpsMillis)"))
 }
 // The editor and the join screen place the layout clear of the cutout; play places it on the same area.
 @Test fun the_controls_play_clear_of_the_cutout_as_the_editor_places_them() {
  assertTrue(screen.contains("Box(Modifier.matchParentSize().windowInsetsPadding(WindowInsets.displayCutout)){PlayControls(app,q,phone)}"))
  assertTrue(java.io.File("src/main/java/app/mygs/phone/controllers/EditorScreen.kt").readText().contains("windowInsetsPadding(WindowInsets.displayCutout)"))
 }

 @Test fun play_uses_the_edge_handle_and_join_keeps_its_menu_button() {
  assertFalse(Regex("""\bMenuButton\s*\(""").containsMatchIn(screen))
  val join=java.io.File("src/main/java/app/mygs/phone/devices/JoinScreen.kt").readText()
  assertTrue(join.contains("MenuButton({toggle()},Modifier.align(Alignment.TopStart))"))
 }

 @Test fun the_panel_fills_the_play_area_outside_the_cutout_padding() {
  val playing=screen.substringAfter("// A picture-in-picture window shows the game alone.")
  assertTrue(playing.lines().joinToString("\n"){it.trim()}.contains("""
   if(player.phase is Phase.Playing&&!player.session.pip){
   TextEntry(player,(player::motion).takeIf{captured})
   Overlay(app)
  """.trimIndent()))
  val overlay=screen.substringAfter("private fun BoxScope.Overlay").substringBefore("private fun BoxScope.PlayControls")
  assertTrue(overlay.lines().joinToString("\n"){it.trim()}.contains("""
   Box(Modifier.matchParentSize().windowInsetsPadding(WindowInsets.displayCutout)){PlayControls(app,q,phone)}
   SlidingPlayPanel(app, phone, Modifier.matchParentSize())
  """.trimIndent()))
 }

 @Test fun the_handle_uses_the_full_panel_height_and_takes_only_its_own_touches() {
  val panel = java.io.File("src/main/java/app/mygs/phone/play/PlayPanel.kt").readText()
  assertTrue(panel.contains("IntOffset((revealedPixels() - sheetWidthPx) * openingDirection, 0)"))
  assertTrue(panel.contains("handleLeft + revealedPixels() * openingDirection"))
  assertTrue(panel.contains("val playHeight = constraints.maxHeight.toFloat()"))
  assertTrue(panel.contains("position.top(playHeight, handleHeight)"))
  assertTrue(panel.contains("clampHandleTop(handleTop + (movement?.y ?: 0f), playHeight, handleHeight)"))
  val handle = java.io.File("src/main/java/app/mygs/phone/play/MenuButton.kt").readText().substringAfter("fun PanelHandle")
  assertTrue(handle.contains("size(Phone.PanelHandleWidth, Phone.PanelHandleHeight).systemGestureExclusion()"))
  assertTrue(handle.contains("override val minimumTouchTargetSize=DpSize.Zero"))
  assertTrue(handle.contains("orientationLock = Orientation.Horizontal"))
 }

 @Test fun the_panel_uses_a_full_height_rail_at_the_chosen_edge_without_a_backdrop() {
  val panel=java.io.File("src/main/java/app/mygs/phone/play/PlayPanel.kt").readText()
  assertTrue(panel.contains("Box(Modifier.fillMaxSize().tap(Cue.BACK){player.closeMenu()}"))
  assertTrue(panel.contains("align(alignment).then(sheetOffset).fillMaxHeight().width(sheetWidth).clip(edge.innerCorners(Phone.CardRadius))"))
  assertTrue(panel.contains("if (edge == PanelEdge.Left) AbsoluteAlignment.CenterLeft else AbsoluteAlignment.CenterRight"))
  assertTrue(panel.contains("if (edge == PanelEdge.Left) LayoutDirection.Rtl else LayoutDirection.Ltr"))
  assertTrue(panel.contains("CompositionLocalProvider(LocalLayoutDirection provides rowDirection)"))
  assertTrue(panel.contains("if (edge == PanelEdge.Left) WindowInsetsSides.Left else WindowInsetsSides.Right"))
  assertTrue(panel.contains("WindowInsets.displayCutout.only(outerSide + WindowInsetsSides.Vertical)"))
  assertTrue(panel.contains(".background(PlayPanelBackground).pointerInput(Unit){detectTapGestures{}}.windowInsetsPadding(contentCutout)"))
  val rows=panel.indexOf("SettingMenuHost(Modifier.weight(1f).fillMaxHeight(),menu)")
  val rail=panel.indexOf("Column(Modifier.width(RAIL).fillMaxHeight()")
  assertTrue(rows>=0&&rail>rows)
  assertTrue(panel.contains("if(p==PanelPage.LEAVE)Spacer(Modifier.weight(1f))"))
 }
}
