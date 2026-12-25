package app.mygs.phone.play

import app.mygs.phone.game.FakePrefs
import org.junit.Assert.assertEquals
import org.junit.Test

class PanelHandlePositionTest {
 @Test fun the_release_chooses_the_nearer_edge_and_keeps_its_edge_at_the_midpoint() {
  assertEquals(PanelEdge.Left, nearestPanelEdge(199f, 400f, PanelEdge.Right))
  assertEquals(PanelEdge.Right, nearestPanelEdge(201f, 400f, PanelEdge.Left))
  for (edge in PanelEdge.entries) assertEquals(edge, nearestPanelEdge(200f, 400f, edge))
 }

 @Test fun the_handle_top_stays_inside_the_play_area() {
  assertEquals(0f, clampHandleTop(-20f, 400f, 64f), 0f)
  assertEquals(140f, clampHandleTop(140f, 400f, 64f), 0f)
  assertEquals(336f, clampHandleTop(420f, 400f, 64f), 0f)
  assertEquals(0f, clampHandleTop(10f, 48f, 64f), 0f)
 }

 @Test fun the_saved_fraction_scales_and_clamps_at_the_new_height() {
  val position = releasedHandlePosition(10f, 300f, 400f, 400f, 64f, PanelEdge.Right)
  assertEquals(PanelEdge.Left, position.edge)
  assertEquals(0.75f, position.heightFraction, 0f)
  assertEquals(600f, position.top(800f, 64f), 0f)
  assertEquals(96f, position.top(160f, 64f), 0f)
  assertEquals(0.84f, releasedHandlePosition(10f, 420f, 400f, 400f, 64f, PanelEdge.Right).heightFraction, 0f)
 }

 @Test fun a_fresh_phone_starts_at_the_right_edge_in_the_top_quarter() {
  val position = PanelHandlePreferences(FakePrefs()).load()
  assertEquals(PanelEdge.Right, position.edge)
  assertEquals(50f, position.top(400f, 64f), 0f)
 }

 @Test fun a_new_reader_restores_the_released_position_from_phone_preferences() {
  val prefs = FakePrefs()
  val position = PanelHandlePosition(PanelEdge.Left, 0.65f)
  PanelHandlePreferences(prefs).save(position)
  assertEquals(position, PanelHandlePreferences(prefs).load())
 }
}
