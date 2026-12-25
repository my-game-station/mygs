package app.mygs.core.stream

import app.mygs.core.stream.LaunchSteps.Step.*
import org.junit.Assert.*
import org.junit.Test

/** A starting game's steps: the model's rules and the host's `launch_progress` event read into it. */
class LaunchStepsTest {
 private val stages=listOf("checking","starting_steam","signing_in","starting_game","playing")
 private fun starting():TestPlayer=TestPlayer().also{it.phase=Phase.Starting(TestPlayer.TITLE,TestPlayer.GAME,"Starting")}
 private fun TestPlayer.now()=phase as Phase.Starting

 @Test fun an_older_host_shows_its_two_words_and_no_bar(){
  val s=LaunchSteps().next("preparing",null,null,null)
  assertEquals("Preparing",s.text);assertTrue(s.segments.isEmpty())
  assertEquals("Starting",s.next("starting",null,null,null).text)
 }

 @Test fun the_bar_marks_done_current_and_pending_without_playing(){
  val s=LaunchSteps().next("preparing","signing_in",stages,null)
  assertEquals(listOf(DONE,DONE,CURRENT,PENDING),s.segments)
  assertEquals("Signing in",s.text)
  assertEquals(listOf(DONE,DONE,DONE,DONE),s.next("starting","playing",null,null).segments)
  // No step named yet: nothing is done.
  assertEquals(listOf(PENDING,PENDING,PENDING,PENDING),LaunchSteps().next("preparing",null,stages,null).segments)
 }

 @Test fun a_step_never_moves_back_and_an_unknown_one_is_ignored(){
  val s=LaunchSteps().next("preparing","signing_in",stages+"mystery",null)
  assertEquals(stages,s.stages)
  assertEquals("signing_in",s.next("preparing","starting_steam",null,"repeat").stage)
  assertEquals("signing_in",s.next("preparing","mystery",null,null).stage)
  assertEquals("signing_in",s.next("preparing","null",null,null).stage)
  assertEquals("starting_game",s.next("starting","starting_game",null,null).stage)
 }

 @Test fun the_note_follows_the_host(){
  var s=LaunchSteps().next("preparing","signing_in",stages,"slow")
  assertEquals("Signing in · Slow to answer",s.text)
  s=s.next("preparing","signing_in",null,"repeat");assertEquals("Signing in again",s.text)
  s=s.next("preparing","signing_in",null,"slow");assertEquals("Signing in · Slow to answer",s.text)
  s=s.next("preparing","signing_in",null,"none");assertEquals("Signing in",s.text)
  assertNull(s.next("preparing","signing_in",null,"loud").note)
  assertNull(s.next("preparing","signing_in",null,"null").note)
 }

 @Test fun passed_steps_show_one_after_the_other_and_never_ahead_of_the_host(){
  val host=LaunchSteps().next("preparing","starting_game",stages,"slow")
  val seen=generateSequence(host.after(null)){step->host.after(step).takeIf{host.shownAt(step)!==host}}.map{host.shownAt(it).text}.toList()
  assertEquals(listOf("Checking","Starting Steam","Signing in","Starting game · Slow to answer"),seen)
  // A bar further than this host's word, an update and Playing show the host as it is.
  assertSame(host,host.shownAt("playing"))
  val update=host.copy(progress=0.4);assertSame(update,update.shownAt("checking"))
  val playing=host.next("starting","playing",null,null);assertSame(playing,playing.shownAt("checking"))
  // An older host names no step.
  val old=LaunchSteps().next("preparing",null,null,null);assertSame(old,old.shownAt(old.after(null)))
 }

 @Test fun the_event_of_a_newer_host_fills_the_bar(){
  val p=starting()
  p.control("""{"ok":true,"mygs_action":"launch_progress","phase":"preparing","stage":"starting_steam","stages":["checking","starting_steam","signing_in","starting_game","playing"],"note":null}""")
  assertEquals("Starting Steam",p.now().stage);assertEquals(listOf(DONE,CURRENT,PENDING,PENDING),p.now().steps!!.segments)
  p.control("""{"ok":true,"mygs_action":"launch_progress","phase":"preparing","stage":"signing_in","stages":["checking","starting_steam","signing_in","starting_game","playing"],"note":"slow"}""")
  assertEquals("Signing in · Slow to answer",p.now().stage)
  // The second sign-in: the step stays, the note says it runs again.
  p.control("""{"ok":true,"mygs_action":"launch_progress","phase":"preparing","stage":"starting_steam","stages":["checking","starting_steam","signing_in","starting_game","playing"],"note":"repeat"}""")
  assertEquals("Signing in again",p.now().stage);assertEquals(listOf(DONE,DONE,CURRENT,PENDING),p.now().steps!!.segments)
  // The launch is over: the next word is the stream's and the bar goes.
  p.control("""{"ok":true,"media_state":"starting"}""")
  assertEquals("Waiting for the picture",p.now().stage);assertNull(p.now().steps)
 }

 @Test fun a_store_update_shows_its_progress_while_the_launch_prepares(){
  val p=starting()
  val stages=""""stages":["checking","starting_steam","starting_game","playing"]"""
  p.control("""{"ok":true,"mygs_action":"launch_progress","phase":"preparing","stage":"checking",$stages,"note":null,"progress":0.42}""")
  assertEquals("Updating 42%",p.now().stage)
  // The update ended: the next frame has none, and the step's word comes back.
  p.control("""{"ok":true,"mygs_action":"launch_progress","phase":"preparing","stage":"starting_steam",$stages,"note":null}""")
  assertEquals("Starting Steam",p.now().stage)
  // Out of range or while starting: no progress.
  assertNull(LaunchSteps().next("preparing","checking",null,null,1.5).progress)
  assertNull(LaunchSteps().next("starting","checking",null,null,0.5).progress)
 }

 @Test fun the_event_of_an_older_host_keeps_the_word(){
  val p=starting()
  p.control("""{"ok":true,"mygs_action":"launch_progress","phase":"preparing"}""")
  assertEquals("Preparing",p.now().stage);assertTrue(p.now().steps!!.segments.isEmpty())
  p.control("""{"ok":true,"mygs_action":"launch_progress","phase":"starting"}""")
  assertEquals("Starting",p.now().stage)
 }
}
