package app.mygs.receiver

import org.junit.Assert.*
import org.junit.Test

class StreamConditionsTest {
 private val home=LinkSample(-50,866,5180,"aa")
 @Test fun firstReadingAndSteadyLinkAreNotChanges(){
  assertTrue(linkChanges(null,home).isEmpty())
  assertTrue(linkChanges(home,home.copy(rssi=-70,linkMbps=400)).isEmpty())
 }
 @Test fun roamBandAndChannelSwitchesAreNamed(){
  assertEquals(listOf("roam"),linkChanges(home,home.copy(bssid="bb")))
  assertEquals(listOf("band 5 GHz->2.4 GHz"),linkChanges(home,home.copy(frequencyMhz=2437)))
  assertEquals(listOf("roam","channel 5180->5200MHz"),linkChanges(home,home.copy(frequencyMhz=5200,bssid="bb")))
  assertEquals(listOf("left_wifi"),linkChanges(home,null))
 }
 @Test fun hiddenBssidIsNotARoam(){
  assertTrue(linkChanges(home.copy(bssid=null),home).isEmpty())
 }
 @Test fun adviceOnlyWhenLossLinesUpWithTwoPointFour(){
  assertNull(linkAdvice(5180,true,true))
  assertNull(linkAdvice(2437,true,false))
  assertEquals("Drops on 2.4 GHz Wi-Fi. Use 5 GHz Wi-Fi or Ethernet.",linkAdvice(2437,null,true))
  assertTrue(linkAdvice(2437,true,true)!!.contains("Bluetooth"))
 }
 @Test fun onlyRecentNetworkDropsCountAsLinkLoss(){
  val log=DropLog()
  val now=100_000_000_000L
  repeat(2){log.record(DropEvent(now-it,DropCause.PACKET_LOSS,it.toLong()))}
  log.record(DropEvent(now,DropCause.DECODER_STALL,9))
  log.record(DropEvent(now-40_000_000_000L,DropCause.LATE,8))
  assertFalse(log.recentLinkLoss(now))
  log.record(DropEvent(now,DropCause.WINDOW_FULL,3))
  assertTrue(log.recentLinkLoss(now))
 }
}
