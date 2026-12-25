package app.mygs.receiver

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class OverlayStickGuardTest {
 @Test fun an_overlay_blocks_only_the_pad_that_was_held_when_it_opened(){
  val guard=OverlayStickGuard()
  assertFalse(guard.blocks(1,pushed=true,overlay=false))
  assertFalse(guard.blocks(2,pushed=false,overlay=false))
  guard.reset()

  assertTrue(guard.blocks(1,pushed=true,overlay=true))
  assertFalse(guard.blocks(2,pushed=true,overlay=true))
  assertTrue(guard.blocks(1,pushed=false,overlay=true))
  assertFalse(guard.blocks(1,pushed=true,overlay=true))
 }
}
