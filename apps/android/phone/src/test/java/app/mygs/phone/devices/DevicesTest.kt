package app.mygs.phone.devices

import app.mygs.core.group.NearbyRow
import app.mygs.ui.group.NearbyItem
import androidx.compose.ui.unit.dp
import app.mygs.ui.group.choiceCircle
import app.mygs.ui.group.digitsText
import app.mygs.ui.group.nearbyItems
import app.mygs.ui.group.pickLine
import org.junit.Assert.*
import org.junit.Test

class DevicesTest {
 private val rows=listOf(
  NearbyRow("a".repeat(64),"studybook",group=false,kind="computer"),
  NearbyRow("b".repeat(64),"Sam",group=true,devices=3),
  NearbyRow("c".repeat(64),"Living room",group=false,kind="tv"),
 )

 @Test fun alone_lists_nearby_devices_and_groups(){
  assertEquals(listOf(
   NearbyItem("a".repeat(64),"studybook","desktop","Pair"),
   NearbyItem("b".repeat(64),"Sam group","3 devices","Ask to join"),
   NearbyItem("c".repeat(64),"Living room","TV","Pair"),
  ),nearbyItems(rows,member=false))
  // A member sees only alone devices, to add.
  assertEquals(listOf("Add","Add"),nearbyItems(rows,member=true).map{it.action})
  assertTrue(nearbyItems(rows,member=false).none{it.line.contains("computer")})
 }

 @Test fun requester_shows_two_digits(){
  assertEquals("42",digitsText(42))
  assertEquals("07",digitsText(7))
  assertEquals("Pick 07 on studybook",pickLine(7,"studybook"))
 }
 @Test fun circles_keep_88_and_shrink_only_when_three_do_not_fit(){
  assertEquals(88.dp,choiceCircle(dialogInside(400.dp)))
  assertEquals(88.dp,choiceCircle(dialogInside(360.dp)))
  assertEquals(88.dp,choiceCircle(dialogInside(1200.dp)))
  // A 320 phone: three circles and two gaps fill the 272 inside exactly.
  val small=choiceCircle(dialogInside(320.dp))
  assertTrue(small<88.dp)
  assertEquals(272f,(small*3+48.dp).value,0.01f)
 }
}
