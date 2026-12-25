package app.mygs.core.join

import app.mygs.core.hosts.PairedHost
import app.mygs.receiver.CloseAnswer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CloseGameTest{
 private val den=PairedHost("h","Den","10.0.0.2",ByteArray(0))
 private fun way(name:String,log:MutableList<String>,received:Boolean,reply:String?=null):CloseWay={told->
  log+=name;if(received)told();log+="$name answered";CloseAnswer(received,reply)
 }

 /** The session that plays the game takes the close; the app may go as soon as the host has it, not only once the game is down. */
 @Test fun the_live_session_closes_the_game_and_nothing_else_is_tried(){
  val log=mutableListOf<String>()
  val answer=closeOver(listOf(way("live",log,true,"""{"ok":true}"""),way("own",log,true))){log+="host has it"}
  assertEquals(listOf("live","host has it","live answered"),log)
  assertNull(closeFailure(den,answer))
 }
 @Test fun a_session_that_is_gone_gives_way_to_a_new_connection(){
  val log=mutableListOf<String>()
  closeOver(listOf(way("live",log,false),way("own",log,true))){log+="host has it"}
  assertEquals(listOf("live","live answered","own","host has it","own answered"),log)
  // One that throws counts as gone too.
  log.clear();closeOver(listOf({error("closed")},way("own",log,true))){log+="host has it"}
  assertEquals(listOf("own","host has it","own answered"),log)
 }
 @Test fun a_close_that_never_got_there_lets_the_app_go_and_says_so(){
  var settled=0
  val answer=closeOver(listOf({CloseAnswer(false)},{error("no route")})){settled++}
  assertEquals(1,settled);assertEquals("Den did not answer",closeFailure(den,answer))
 }
 @Test fun aCloseTheHostHasNotAnsweredYetIsNotAFailure(){
  assertNull(closeFailure(den,CloseAnswer(true)))
  assertNull(closeFailure(den,CloseAnswer(true,"""{"ok":true}""")))
 }
 @Test fun aCloseTheHostRefusedSaysWhy(){
  assertEquals("Cleanup failed",closeFailure(den,CloseAnswer(true,"""{"ok":false,"message":"cleanup failed."}""")))
  assertEquals("The game could not be closed",closeFailure(den,CloseAnswer(true,"""{"ok":false}""")))
 }
 /** The host left the list while its game streamed: the stream still ends, and the player hears why. */
 @Test fun aStreamWhoseHostIsNoLongerPairedStillEnds(){
  val ended=java.util.concurrent.CountDownLatch(1);var why:String?=null
  closeUnpaired({received->received();ended.countDown();CloseAnswer(true)}){why=it}
  assertTrue(ended.await(5,java.util.concurrent.TimeUnit.SECONDS))
  assertEquals("The host is no longer paired",why)
 }
}
