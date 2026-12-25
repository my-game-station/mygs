package app.mygs.receiver.tv

import android.view.KeyEvent
import app.mygs.receiver.tv.ShelfInput.*
import app.mygs.receiver.tv.ShelfZone.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.library.MainAction

class ShelfKeysTest {
 private fun key(zone:ShelfZone,input:ShelfInput,hasMain:Boolean=true,onButtons:Boolean=true)=shelfKey(zone,input,hasMain,onButtons)

 @Test fun aOnCoverRunsMain()=assertEquals(ShelfMove.RunMain,key(COVER,A))
 @Test fun aOnCoverWithoutMainErrors()=assertEquals(ShelfMove.Error,key(COVER,A,hasMain=false))
 /** No stop on the buttons at rest: Down goes straight into the game view. */
 @Test fun downFromCoverGoesToTheGameView()=assertEquals(ShelfMove.Focus(DETAILS),key(COVER,DOWN))
 @Test fun upFromTheGameViewsButtonsGoesToCover()=assertEquals(ShelfMove.Focus(COVER),key(DETAILS,UP,onButtons=true))
 @Test fun bFromTheButtonsGoesToCover()=assertEquals(ShelfMove.Focus(COVER),key(DETAILS,B,onButtons=true))
 @Test fun bFromDetailsGoesToCover()=assertEquals(ShelfMove.Focus(COVER),key(DETAILS,B,onButtons=false))
 @Test fun upInsideDetailsPasses()=assertEquals(ShelfMove.Pass,key(DETAILS,UP,onButtons=false))
 @Test fun upFromCoverGoesToTabs()=assertEquals(ShelfMove.Tabs,key(COVER,UP))
 @Test fun yOnCoverOpensTheGamesMenu()=assertEquals(ShelfMove.Menu,key(COVER,Y))
 @Test fun yOnPlayOnlyOpensTheMenu()=assertFacePress(DETAILS,KeyEvent.KEYCODE_BUTTON_Y,ShelfMove.Menu)
 @Test fun yOnCoverOnlyOpensTheMenu()=assertFacePress(COVER,KeyEvent.KEYCODE_BUTTON_Y,ShelfMove.Menu)
 @Test fun xOnPlayIsSwallowed()=assertFacePress(DETAILS,KeyEvent.KEYCODE_BUTTON_X,ShelfMove.Consume)
 @Test fun xOnCoverIsSwallowed()=assertFacePress(COVER,KeyEvent.KEYCODE_BUTTON_X,ShelfMove.Consume)

 private fun assertFacePress(zone:ShelfZone,code:Int,first:ShelfMove){
  val moves=listOf(KeyEvent.ACTION_DOWN to 0,KeyEvent.ACTION_DOWN to 1,KeyEvent.ACTION_UP to 0)
   .map{(action,repeat)->shelfFaceKey(zone,code,action,repeat,launcher=true)}
  assertEquals(listOf(first,ShelfMove.Consume,ShelfMove.Consume),moves)
 }
 @Test fun bOnCoverPasses()=assertEquals(ShelfMove.Pass,key(COVER,B))
 @Test fun otherKeysPass(){
  assertEquals(ShelfMove.Pass,key(DETAILS,A))
  assertEquals(ShelfMove.Pass,key(DETAILS,DOWN))
  assertEquals(ShelfMove.Pass,key(DETAILS,DOWN,onButtons=false))
 }
 @Test fun aOnACoverNeverInstalls(){
  assertEquals(CoverA.OPEN,coverA(MainAction.INSTALL,wake=false))
  assertEquals(CoverA.RUN,coverA(MainAction.PLAY,wake=false))
  assertEquals(CoverA.RUN,coverA(MainAction.RESUME,wake=false))
  assertEquals(CoverA.RUN,coverA(MainAction.INSTALL,wake=true))
  assertEquals(CoverA.NONE,coverA(MainAction.BACK,wake=false))
 }
 /** MyGS Launcher never draws Play armed beside the focused cover: only one thing looks focused. */
 @Test fun onlyMygsTvArmsTheMainButton(){
  assertEquals(true,shelfArmed(COVER,launcher=false))
  assertEquals(false,shelfArmed(DETAILS,launcher=false))
  assertEquals(false,shelfArmed(COVER,launcher=true))
  assertEquals(false,shelfArmed(DETAILS,launcher=true))
 }

 /** Moving along the covers opens no game; its buttons and details do. */
 @Test fun a_selected_cover_is_not_an_opened_game(){assertFalse(opensGame(ShelfZone.COVER));assertTrue(opensGame(ShelfZone.DETAILS))}
}
