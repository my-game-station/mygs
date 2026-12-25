package app.mygs.phone.play

import org.junit.Assert.*
import org.junit.Test

class OwedForegroundTest {
 @Test fun a_stop_before_the_service_is_in_the_foreground_waits_for_it(){
  val o=OwedForeground();o.start()
  assertFalse("stopping now would end the app",o.stop())
  assertTrue("so the service stops itself once it got there",o.met())
  assertFalse("once",o.met());assertTrue(o.stop())
 }
 @Test fun a_stop_later_is_direct_and_a_new_start_takes_a_waiting_stop_back(){
  val o=OwedForeground();o.start();assertFalse(o.met());assertTrue(o.stop())
  o.start();assertFalse(o.stop());o.start();assertFalse("played again meanwhile",o.met())
 }
}
