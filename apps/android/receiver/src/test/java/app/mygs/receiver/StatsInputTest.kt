package app.mygs.receiver

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Test

class StatsInputTest {
 @Test fun menuTogglesOncePerLongPressAndNeverForwards() {
  val key=TvStatsKey()
  val consumed=TvStatsKey.Result(true,false)
  fun event(action:Int,repeat:Int,ms:Long)=key.key(KeyEvent.KEYCODE_MENU,action,repeat,ms,500)
  assertEquals(consumed,event(KeyEvent.ACTION_DOWN,0,0))
  assertEquals(consumed,event(KeyEvent.ACTION_UP,0,300))
  assertEquals(consumed,event(KeyEvent.ACTION_DOWN,0,0))
  assertEquals(TvStatsKey.Result(true,true),event(KeyEvent.ACTION_DOWN,1,500))
  assertEquals(consumed,event(KeyEvent.ACTION_DOWN,2,600))
  assertEquals(consumed,event(KeyEvent.ACTION_UP,0,800))
 }

 @Test fun infoAndRedToggleOnInitialDownAndNeverForward() {
  val key=TvStatsKey()
  for(code in listOf(KeyEvent.KEYCODE_INFO,KeyEvent.KEYCODE_PROG_RED)){
   assertEquals(TvStatsKey.Result(true,true),key.key(code,KeyEvent.ACTION_DOWN,0,0,500))
   assertEquals(TvStatsKey.Result(true,false),key.key(code,KeyEvent.ACTION_DOWN,1,500,500))
   assertEquals(TvStatsKey.Result(true,false),key.key(code,KeyEvent.ACTION_UP,0,700,500))
  }
  assertEquals(TvStatsKey.Result(false,false),key.key(KeyEvent.KEYCODE_BUTTON_A,KeyEvent.ACTION_DOWN,0,0,500))
 }
}
