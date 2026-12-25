package app.mygs.receiver.tv

import app.mygs.receiver.tv.PromptKeys.Route
import org.junit.Assert.assertEquals
import org.junit.Test

class PromptKeysTest {
 private val a=96;private val b=97;private val right=22

 @Test fun theControllerAnswersAPromptAndTheGameGetsNothing(){
  val k=PromptKeys()
  // Right moves, A chooses: down and up both go to the prompt.
  for(code in listOf(right,a)){
   assertEquals(Route.PROMPT,k.route(true,7,code,down=true))
   assertEquals(Route.PROMPT,k.route(true,7,code,down=false))
  }
  // B is the back answer.
  assertEquals(Route.PROMPT,k.route(true,7,b,down=true));assertEquals(Route.PROMPT,k.route(true,7,b,down=false))
 }

 @Test fun aPressFromTheGameDoesNotAnswerAndThePressThatAnsweredDoesNotReachTheGame(){
  val k=PromptKeys()
  // B held in the game when the prompt opens: its release answers nothing.
  assertEquals(Route.GAME,k.route(false,7,b,down=true))
  assertEquals(Route.SWALLOW,k.route(true,7,b,down=false))
  // A answered on its press and the prompt closed: its repeat and release stay away from the game.
  assertEquals(Route.PROMPT,k.route(true,7,a,down=true))
  assertEquals(Route.SWALLOW,k.route(false,7,a,down=true))
  assertEquals(Route.SWALLOW,k.route(false,7,a,down=false))
  // After that the game gets the controller again, this pad and another.
  assertEquals(Route.GAME,k.route(false,7,a,down=true));assertEquals(Route.GAME,k.route(false,7,a,down=false))
  assertEquals(Route.PROMPT,k.route(true,8,a,down=true));k.clear()
  assertEquals(Route.GAME,k.route(false,8,a,down=false))
 }
}
