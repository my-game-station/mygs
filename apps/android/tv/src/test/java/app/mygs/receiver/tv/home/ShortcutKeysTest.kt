package app.mygs.receiver.tv

import android.view.KeyEvent.*
import app.mygs.receiver.PadBit
import org.junit.Assert.assertEquals
import org.junit.Test

class ShortcutKeysTest {
 private val keys=ShortcutKeys()

 @Test fun menuTogglesOnlyOnFreshPresses(){
  val code=KEYCODE_MENU
  assertEquals(ShortcutAction.OPEN,keys.key(code,true,0,false,1,10,false,true))
  assertEquals(ShortcutAction.CONSUME,keys.key(code,true,1,false,1,10,true,true))
  assertEquals(ShortcutAction.CONSUME,keys.key(code,false,0,false,1,10,true,true))
  assertEquals(ShortcutAction.CLOSE,keys.key(code,true,0,false,1,40,true,true))
  assertEquals(ShortcutAction.CONSUME,keys.key(code,false,0,false,1,40,false,true))
 }

 @Test fun startIsLeftToTheScreen(){
  for(open in listOf(false,true)){
   assertEquals(ShortcutAction.PASS,keys.key(KEYCODE_BUTTON_START,true,0,false,1,10,open,true))
   assertEquals(ShortcutAction.PASS,keys.key(KEYCODE_BUTTON_START,false,0,false,1,10,open,true))
  }
 }

 @Test fun controllerMenuCodesReachTheScreenAsStart(){
  assertEquals(KEYCODE_BUTTON_START,shortcutMenuKey(PadBit.START))
  assertEquals(KEYCODE_MENU,shortcutMenuKey(-1))
 }

 @Test fun heldSelectOpensOnceAndShortSelectStillTaps(){
  fun select(down:Boolean, canceled:Boolean=false,device:Int=1,at:Long=10,open:Boolean=false)=
   keys.key(KEYCODE_BUTTON_SELECT,down,0,canceled,device,at,open,true)
  assertEquals(ShortcutAction.ARM_SELECT,select(true))
  assertEquals(ShortcutAction.CONSUME,select(false,device=2))
  assertEquals(ShortcutAction.TAP_SELECT,select(false))
  assertEquals(ShortcutAction.CONSUME,keys.selectHeld(1,10,false,true))
  assertEquals(ShortcutAction.ARM_SELECT,select(true,at=20))
  assertEquals(ShortcutAction.OPEN,keys.selectHeld(1,20,false,true))
  assertEquals(ShortcutAction.CONSUME,keys.selectHeld(1,20,true,true))
  assertEquals(ShortcutAction.CONSUME,select(false,at=20,open=true))
  assertEquals(ShortcutAction.ARM_SELECT,select(true,at=30))
  assertEquals(ShortcutAction.CONSUME,select(false,canceled=true,at=30))
 }

 @Test fun overlappingSelectTapsFromTwoControllersBothReachTheLauncher(){
  fun select(device:Int,at:Long,down:Boolean)=keys.key(KEYCODE_BUTTON_SELECT,down,0,false,device,at,false,true)
  assertEquals(ShortcutAction.ARM_SELECT,select(1,10,true))
  assertEquals(ShortcutAction.ARM_SELECT,select(2,20,true))
  assertEquals(ShortcutAction.TAP_SELECT,select(1,10,false))
  assertEquals(ShortcutAction.TAP_SELECT,select(2,20,false))
 }

 @Test fun selectReleaseAtThresholdAndDeviceRemoval(){
  assertEquals(ShortcutAction.ARM_SELECT,keys.key(KEYCODE_BUTTON_SELECT,true,0,false,1,10,false,true))
  assertEquals(ShortcutAction.OPEN,keys.key(KEYCODE_BUTTON_SELECT,false,0,false,1,10,false,true,heldMs=600))
  assertEquals(ShortcutAction.ARM_SELECT,keys.key(KEYCODE_BUTTON_SELECT,true,0,false,1,20,false,true))
  keys.cancelSelect(device=1)
  assertEquals(ShortcutAction.CONSUME,keys.selectHeld(1,20,false,true))
  assertEquals(ShortcutAction.CONSUME,keys.key(KEYCODE_BUTTON_SELECT,false,0,false,1,20,false,true))
 }

 @Test fun backClosesOnReleaseAndActiveStreamsGetTheirKeys(){
  for(code in listOf(KEYCODE_BUTTON_B,KEYCODE_BACK,KEYCODE_ESCAPE)){
   assertEquals(ShortcutAction.CONSUME,keys.key(code,true,0,false,1,10,true,true))
   assertEquals(ShortcutAction.CLOSE,keys.key(code,false,0,false,1,10,true,true))
  }
  for(code in listOf(KEYCODE_MENU,KEYCODE_BUTTON_START,KEYCODE_BUTTON_SELECT)){
   assertEquals(ShortcutAction.PASS,keys.key(code,true,0,false,1,20,false,false))
   assertEquals(ShortcutAction.PASS,keys.key(code,false,0,false,1,20,false,false))
  }
  assertEquals(ShortcutAction.ARM_SELECT,keys.key(KEYCODE_BUTTON_SELECT,true,0,false,1,30,false,true))
  assertEquals(ShortcutAction.CONSUME,keys.selectHeld(1,30,false,false))
  assertEquals(ShortcutAction.CONSUME,keys.key(KEYCODE_BUTTON_SELECT,false,0,false,1,30,false,false))
 }
 @Test fun aSelectTapIsReplayedAsADownThenAnUp(){
  data class Ev(val action:Int,val key:Int,val down:Long)
  val held=Ev(ACTION_UP,KEYCODE_BUTTON_SELECT,30)
  assertEquals(listOf(Ev(ACTION_DOWN,KEYCODE_BUTTON_SELECT,30),Ev(ACTION_UP,KEYCODE_BUTTON_SELECT,30)),tapReplay(held){e,a->e.copy(action=a)})
 }
}
