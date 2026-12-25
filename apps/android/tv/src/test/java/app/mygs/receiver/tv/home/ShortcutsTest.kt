package app.mygs.receiver.tv

import app.mygs.receiver.tv.PadKey.*
import org.junit.Assert.*
import org.junit.Test

class ShortcutsTest {
 @Test fun launcherListsContextSpecificKeys(){
  val places=shortcuts(launcher=true).associate{it.title to it.shortcuts}
  assertEquals(listOf("Home","Apps and inputs","Games row","Game page","Settings","Downloads and Devices","Notifications","While streaming"),places.keys.toList())
  fun expect(place:String,action:String,vararg keys:PadKey,hold:Boolean=false,chord:Boolean=false){
   assertTrue("$place: $action",Shortcut(action,keys.toList(),hold,chord) in places.getValue(place))
  }
  expect("Home","Toggle Shortcuts",REMOTE_MENU)
  expect("Home","Open Settings",START)
  expect("Home","Open Shortcuts",SELECT,hold=true)
  expect("Home","Toggle Notifications",SELECT)
  expect("Home","Search outside Games",X)
  assertTrue(Shortcut("Open tile menu",listOf(Y),orHold=A) in places.getValue("Apps and inputs"))
  expect("Apps and inputs","Reorder app",HORIZONTAL)
  expect("Games row","Open game menu",Y)
  expect("Games row","Open game details",DOWN)
  expect("Game page","Switch settings tabs",LB,RB,L2,R2)
  expect("Game page","Move player",LB,RB)
  expect("Settings","Switch categories",L2,R2)
  expect("Downloads and Devices","Finish controller test",B,hold=true)
  expect("Notifications","Go to Dismiss",RIGHT,X)
  expect("Notifications","Clear all",Y)
  expect("While streaming","Open play menu",SELECT,START,hold=true,chord=true)
  expect("While streaming","Send Guide to game",GUIDE,hold=true)
  assertFalse(places.getValue("While streaming").any{REMOTE_BACK in it.keys||INFO in it.keys})
 }

 @Test fun remoteListsItsOwnPlayControls(){
  val places=shortcuts(launcher=true,controller=false).associate{it.title to it.shortcuts}
  assertTrue(Shortcut("Open tile menu",listOf(A),hold=true) in places.getValue("Apps and inputs"))
  val play=places.getValue("While streaming")
  assertTrue(Shortcut("Open play menu",listOf(REMOTE_BACK)) in play)
  assertTrue(Shortcut("Toggle stream stats",listOf(INFO,RED),orHold=REMOTE_MENU) in play)
  assertFalse(play.any{GUIDE in it.keys||START in it.keys})
 }

 @Test fun rowToolsUseTheDirectionOfTheStartEdge(){
  for((rtl,key) in listOf(false to LEFT,true to RIGHT)){
   val tools=shortcuts(launcher=true,rtl=rtl).flatMap{it.shortcuts}.filter{it.action.startsWith("Open row tools")}
   assertEquals(2,tools.size)
   assertTrue(tools.all{it.keys==listOf(key)})
  }
 }

 @Test fun tvListsItsShelfAndSharedActions(){
  val places=shortcuts(launcher=false).associate{it.title to it.shortcuts}
  assertEquals(listOf("Library","Game shelf","Game page","Settings","Downloads and Devices","While streaming"),places.keys.toList())
  assertFalse(places.getValue("Game shelf").any{Y in it.keys||LEFT in it.keys})
  assertFalse(places.getValue("Library").any{it.action.contains("Notifications")||X in it.keys||START in it.keys})
  assertTrue(places.getValue("Library").any{it.hold&&it.keys==listOf(SELECT)})
 }
}
