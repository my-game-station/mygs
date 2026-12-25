package app.mygs.core.virtual

import org.junit.Assert.*
import org.junit.Test

class EditHistoryTest {
 private val start=VirtualController("v","V",Kind.XBOX,listOf(Control.DPad("d",0.5f,0.5f)),GyroSetting())

 @Test fun undo_restores_previous() {
  val h=EditHistory(start)
  h.apply{it.copy(name="One")};h.apply{it.copy(name="Two")}
  assertEquals("Two",h.current.name);assertTrue(h.canUndo)
  h.undo();assertEquals("One",h.current.name)
  h.undo();assertEquals(start,h.current);assertFalse(h.canUndo)
 }

 @Test fun undo_at_start_is_noop() {
  val h=EditHistory(start)
  h.undo()
  assertEquals(start,h.current);assertFalse(h.canUndo)
 }

 @Test fun a_change_that_changes_nothing_is_not_a_step() {
  val h=EditHistory(start)
  h.apply{it}
  assertFalse(h.canUndo)
 }

 @Test fun changes_of_one_group_undo_together() {
  val h=EditHistory(start)
  h.apply{it.copy(name="A")}
  // A slider dragged through three steps is one undo.
  for(n in listOf("B1","B2","B3"))h.apply("opacity:d"){it.copy(name=n)}
  h.apply{it.copy(name="C")}
  h.undo();assertEquals("B3",h.current.name)
  h.undo();assertEquals("A",h.current.name)
 }
 @Test fun a_slider_let_go_starts_a_new_step() {
  val h=EditHistory(start)
  h.apply("opacity:d"){it.copy(name="A")};h.endGroup();h.apply("opacity:d"){it.copy(name="B")}
  h.undo();assertEquals("A",h.current.name)
 }
}
