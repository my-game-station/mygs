package app.mygs.phone.play

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ServiceNeedTest {
 /** Close game ends the play and starts a close at the same moment: the service stays until the host has it. */
 @Test fun the_service_outlives_the_game_until_its_close_has_arrived(){
  val n=ServiceNeed();n.play=true
  n.close=true;n.play=false;assertTrue(n.any)
  n.close=false;assertFalse(n.any)
  // Another game started meanwhile keeps it.
  n.close=true;n.play=true;n.close=false;assertTrue(n.any)
 }
}
