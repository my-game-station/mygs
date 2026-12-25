package app.mygs.receiver.tv

import app.mygs.receiver.tv.QuestionBack.Action
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class QuestionBackTest {
 private val back=QuestionBack()
 private var question=true
 private var open=false
 private var backs=0

 private fun down(repeat:Int=0)=back.key(true,repeat,question&&!open)
 private fun hold(){if(back.held(question&&!open))open=true}
 private fun act(){if(back.systemBack()){backs++;open=false}}
 /** A release as Android 16 sends it: its own back, then a key up it has [canceled] after a short press. Before, a key up alone. */
 private fun up(callback:Boolean,canceled:Boolean=callback){
  if(callback)act()
  if(back.key(false,0,question&&!open)==Action.PASS&&!canceled)act()
 }
 private fun onBothPaths(check:(Boolean)->Unit)=listOf(true,false).forEach{question=true;open=false;backs=0;check(it)}

 @Test fun aShortPressIsOneBackAndLeavesTheList()=onBothPaths{callback->
  assertEquals(Action.ARM,down());up(callback)
  hold()
  assertEquals(1,backs);assertFalse(open)
 }

 @Test fun aHoldOpensTheListOnceAndItsReleaseDoesNothing()=onBothPaths{callback->
  down();assertEquals(Action.PASS,down(1));hold();assertTrue(open)
  assertEquals(Action.SWALLOW,down(2))
  assertFalse(back.held(true))
  up(callback,canceled=false)
  assertTrue(open);assertEquals(0,backs)
 }

 @Test fun theNextBackClosesTheList()=onBothPaths{callback->
  down();hold();up(callback,canceled=false)
  assertEquals(Action.PASS,down());up(callback)
  assertFalse(open);assertEquals(1,backs)
 }

 @Test fun withoutAQuestionBackIsLeftAlone()=onBothPaths{callback->
  question=false
  assertEquals(Action.PASS,down());assertEquals(Action.PASS,down(1));hold();assertFalse(open)
  up(callback);assertEquals(1,backs)
 }

 @Test fun aBannerThatComesOrGoesMidPressLeavesOneBack()=onBothPaths{callback->
  down();question=false;hold();assertFalse(open)
  up(callback);assertEquals(1,backs)
  down();question=true;hold();assertFalse(open)
  up(callback);assertEquals(2,backs)
 }

 @Test fun losingTheWindowForgetsThePress(){
  down();back.reset();hold();assertFalse(open)
  down();hold();back.reset();act();assertEquals(1,backs)
 }
}
