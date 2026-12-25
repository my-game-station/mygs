package app.mygs.receiver.tv

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HoldPressTest {
 private val p=HoldPress(500)

 @Test fun shortPressClicksOnRelease(){
  p.down(1000,0)
  assertEquals(Press.CLICK,p.up(1200))
 }

 /** The hold opens as the first repeat comes (the long-press timeout), while held; the rest of that press does nothing. */
 @Test fun holdFiresOnceWhileHeldAndItsReleaseIsSwallowed(){
  assertFalse(p.down(1000,0))
  assertTrue(p.down(1500,1))
  // Held on: the repeats and the release that belong to the opening press reach nothing.
  for(r in 2..40)assertFalse(p.down(1500+r*50L,r))
  assertEquals(Press.NONE,p.up(4000))
 }

 @Test fun longPressFlagIsAHoldWithoutTime(){
  // adb input keyevent --longpress: a down, a repeat flagged long press and the up, all with one eventTime.
  assertFalse(p.down(1000,0));assertTrue(p.down(1000,1,longPress=true))
  assertEquals(Press.NONE,p.up(1000))
  assertTrue(p.down(2000,0,longPress=true))
  assertEquals(Press.NONE,p.up(2000))
 }

 /** A remote that sends no repeat: past the threshold the release is the hold. */
 @Test fun noRepeatIsAHoldOnRelease(){
  assertFalse(p.down(1000,0))
  assertEquals(Press.HOLD,p.up(1600))
 }

 @Test fun aHoldDoesNotCarryToTheNextPress(){
  p.down(1000,0);p.down(1500,1);p.up(1600)
  assertFalse(p.down(2000,0));assertEquals(Press.CLICK,p.up(2100))
  p.down(3000,0);p.cancel()
  assertFalse(p.down(4000,0));assertEquals(Press.CLICK,p.up(4100))
 }

 @Test fun releaseWithoutItsPressDoesNothing(){
  // A key pressed on another item (the menu's Move, a key held before focus came) repeats and is released here.
  assertEquals(Press.NONE,p.up(1000))
  assertFalse(p.down(1000,3))
  assertEquals(Press.NONE,p.up(2000))
 }

 @Test fun eachPressIsReadOnce(){
  p.down(1000,0);p.up(1100)
  assertEquals(Press.NONE,p.up(1200))
 }

 @Test fun focusLostForgetsThePress(){
  p.down(1000,0);p.cancel()
  assertEquals(Press.NONE,p.up(3000))
 }

 @Test fun touchHoldWaitsForTheRelease(){
  assertFalse(p.released())
  p.touchHeld=true
  assertTrue(p.released())
  assertFalse(p.released())
 }
}
