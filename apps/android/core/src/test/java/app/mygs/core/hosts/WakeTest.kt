package app.mygs.core.hosts

import app.mygs.core.group.hosts
import org.junit.Assert.*
import org.junit.Test
import app.mygs.core.group.parseStatus

class WakeTest {
 @Test fun magic_packet_repeats_the_mac_sixteen_times(){
  val address=byteArrayOf(2,18,52,86,120,154.toByte())
  val packet=magicPacket("02:12:34:56:78:9a")!!
  assertArrayEquals(ByteArray(6){-1},packet.copyOfRange(0,6))
  assertEquals(102,packet.size)
  repeat(16){assertArrayEquals(address,packet.copyOfRange(6+it*6,12+it*6))}
  assertNull(magicPacket("ff:ff:ff:ff:ff:ff"))
 }

 @Test fun wake_targets_add_the_stored_address_and_its_subnet_broadcast(){
  assertEquals(listOf("10.0.5.7","10.0.5.255"),storedWakeTargets("10.0.5.7:48189").map{it.hostAddress})
  assertEquals(listOf("192.168.1.255"),storedWakeTargets("192.168.1.255:48189").map{it.hostAddress})
  assertTrue(storedWakeTargets("127.0.0.1:48189").isEmpty())
  assertTrue(storedWakeTargets("[fe80::1]:48189").isEmpty())
  assertTrue(storedWakeTargets("host.local:48189").isEmpty())
  assertTrue(storedWakeTargets("").isEmpty())
 }

 @Test fun a_member_host_carries_its_hints_and_wake_addresses(){
  val status=parseStatus("""{"me":{"id":"${"a".repeat(64)}","name":"TV","kind":"tv"},"incoming":[],"outgoing":null,
   "group":{"id":"g","name":"Home","members":[
    {"id":"${"a".repeat(64)}","name":"TV","kind":"tv","online":true,"this":true,"certificate":"01","hints":{"addresses":[],"names":[],"wake":[]}},
    {"id":"${"b".repeat(64)}","name":"Den","kind":"computer","online":false,"this":false,"certificate":"0203",
     "hints":{"addresses":["10.0.0.2:48189","not an address"],"names":["den.tail.ts.net:48189"],"wake":["02:12:34:56:78:9a"],
      "reported":["10.0.0.2:48189","100.64.0.22:48189"]}}]}}""")
  val host=status.hosts().single()
  assertEquals("Den",host.name)
  assertEquals("10.0.0.2:48189",host.address)
  assertEquals(listOf("10.0.0.2:48189","100.64.0.22:48189"),host.reach)
  assertEquals(listOf("den.tail.ts.net:48189"),host.names)
  assertArrayEquals(magicPacket("02:12:34:56:78:9a"),magicPacket(host.wake!!.single().mac))
 }
}
