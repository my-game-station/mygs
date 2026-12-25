package app.mygs.core.stream

import org.junit.Assert.assertEquals
import org.junit.Test

class StreamPadSeatingTest {
 private fun TestPlayer.connectPads(count:Int) {
  repeat(count){driverPadOpened(-1000-it,"pad-$it",NoHaptics)}
 }
 private fun TestPlayer.seats()=sent.filter{it.optString("type")=="controllers"}.map{
  it.getJSONArray("arrivals").getJSONObject(0).getInt("slot")
 }

 @Test fun expanded_host_capacity_seats_pads_already_connected(){
  val player=TestPlayer().playing()
  player.connectPads(5)
  player.attached()
  assertEquals(listOf(0,1,2,3),player.seats())
  player.control("""{"mygs_action":"input_v2","supported":true}""")
  assertEquals(listOf(0,1,2,3,4),player.seats())
 }

 @Test fun a_waiting_pad_takes_a_vacated_slot_without_input(){
  val player=TestPlayer().playing()
  player.connectPads(5)
  player.attached()
  assertEquals(listOf(0,1,2,3),player.seats())
  player.driverPadGone(-1001)
  assertEquals(listOf(0,1,2,3,1),player.seats())
 }

 @Test fun a_pad_arrival_retries_after_the_command_queue_drains(){
  val player=TestPlayer().playing()
  player.connectPads(2)
  player.acceptPadArrival=false
  player.attached()
  assertEquals(emptyList<Int>(),player.seats())
  player.acceptPadArrival=true
  player.control("""{"mygs_action":"host_metrics","ok":false}""")
  assertEquals(listOf(0,1),player.seats())
 }
}
