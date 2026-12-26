package app.mygs.receiver.tv

import app.mygs.ui.group.REJECT
import app.mygs.ui.group.choiceLabels
import org.junit.Assert.*
import org.junit.Test

class DevicesTest {
 @Test fun approver_initial_focus_is_first_choice(){
  val labels=choiceLabels(listOf(17,42,8))
  // The dialog draws these in order and focuses the first: a choice, never Reject.
  assertEquals("17",labels.first())
  assertEquals(listOf("17","42","08",REJECT),labels)
 }
 @Test fun member_page_has_remove_and_no_rename(){
  for(host in listOf(true,false))for(online in listOf(true,false)){
   val actions=memberActions(host,online,canWake=true)
   assertEquals("Remove from group",actions.last())
   assertTrue(actions.none{it.contains("Rename")})
  }
  assertEquals("Wake",memberActions(host=true,online=false,canWake=true).first())
 }
 @Test fun rawModelIdsReadAsThisTv(){
  assertEquals("This TV",friendlyDeviceName("sdk_google_atv64_amati_x86_64"))
  assertEquals("This TV",friendlyDeviceName(null))
  assertEquals("This TV",friendlyDeviceName("  "))
  assertEquals("Living Room TV",friendlyDeviceName("Living Room TV"))
  assertEquals("SHIELD",friendlyDeviceName("SHIELD"))
  assertEquals("bravia",friendlyDeviceName("bravia"))
 }
}
