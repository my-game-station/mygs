package app.mygs.receiver.tv

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class NoticeRowsTest {
 private fun app(key:String,pkg:String,time:Long)=Notice(key,pkg,key,"",time,false,NoticeAction.OPEN_APP,pkg=pkg)
 private fun host(key:String,time:Long,needs:Boolean=false,id:String="h")=Notice(key,"PC",key,"",time,needs,null,hostId=id,hostItem=key)

 @Test fun needsYouStandAloneFirstThenGroupsByNewest(){
  val shown=shownNotices(listOf(app("a1","mail",5),host("p",1,needs=true),app("b1","chat",9),app("a2","mail",3),host("h1",7)),emptyList())
  val rows=noticeRows(shown,emptySet())
  assertEquals(listOf("p","b1","h1","group:app:mail"),rows.map{it.key})
  val g=rows[3] as NoticeRow.Group
  assertEquals(listOf("a1","a2"),g.items.map{it.key})
 }

 @Test fun anOpenGroupListsItsItemsAfterIt(){
  val rows=noticeRows(listOf(app("a1","mail",5),app("a2","mail",3)),setOf("group:app:mail"))
  assertEquals(listOf("group:app:mail","a1","a2"),rows.map{it.key})
  assertEquals("group:app:mail",(rows[1] as NoticeRow.One).group)
 }

 @Test fun needsYouIsNeverGroupedNorCleared(){
  val shown=listOf(host("p1",9,needs=true),host("p2",8,needs=true),host("e",7))
  assertEquals(listOf("p1","p2","e"),noticeRows(shown,emptySet()).map{it.key})
  assertEquals(listOf("e"),clearAllOf(shown).map{it.key})
  assertEquals(emptyList<Notice>(),dismissedBy(NoticeRow.One(shown[0])))
 }

 @Test fun dismissingAGroupClearsItsClearableItems(){
  val rows=noticeRows(listOf(app("a1","mail",5),app("a2","mail",3),app("b","chat",1)),setOf("group:app:mail"))
  val g=rows[0]
  assertEquals(listOf("a1","a2"),dismissedBy(g).map{it.key})
  assertEquals("b",focusAfterDismiss(rows,rows.takeLast(1),g))
 }

 @Test fun focusGoesToTheNextCardElseTheOneBefore(){
  val rows=noticeRows(listOf(app("a","x",3),app("b","y",2),app("c","z",1)),emptySet())
  assertEquals("b",focusAfter(rows,setOf("a"),"a"))
  assertEquals("b",focusAfter(rows,setOf("c"),"c"))
  assertNull(focusAfter(rows.take(1),setOf("a"),"a"))
 }

 @Test fun rightAndXReachDismissLeftAndBackLeaveIt(){
  assertEquals(NoticeStep.TO_DISMISS,noticeStep(KeyEvent.KEYCODE_DPAD_RIGHT,false,true))
  assertNull(noticeStep(KeyEvent.KEYCODE_MENU,false,true))
  assertEquals(NoticeStep.TO_DISMISS,noticeStep(KeyEvent.KEYCODE_BUTTON_X,false,true))
  assertEquals(NoticeStep.TO_CARD,noticeStep(KeyEvent.KEYCODE_DPAD_LEFT,true,true))
  assertEquals(NoticeStep.TO_CARD,noticeStep(KeyEvent.KEYCODE_BUTTON_X,true,true))
  // A needs-you card has no Dismiss; Right and Left never leave the sheet.
  assertEquals(NoticeStep.STAY,noticeStep(KeyEvent.KEYCODE_DPAD_RIGHT,false,false))
  assertEquals(NoticeStep.STAY,noticeStep(KeyEvent.KEYCODE_DPAD_LEFT,false,true))
  assertEquals(NoticeStep.CLEAR_ALL,noticeStep(KeyEvent.KEYCODE_BUTTON_Y,false,true))
  assertEquals(NoticeStep.CLOSE,noticeStep(KeyEvent.KEYCODE_BUTTON_SELECT,false,true))
  // Up, Down and Select are left to focus search and the card's click.
  assertNull(noticeStep(KeyEvent.KEYCODE_DPAD_DOWN,false,true))
  assertNull(noticeStep(KeyEvent.KEYCODE_DPAD_CENTER,false,true))
 }

 @Test fun backClosesOneLayerAtATime(){
  assertEquals(NoticeStep.TO_CARD,noticeBack(onDismiss=true,inOpenGroup=true))
  assertEquals(NoticeStep.COLLAPSE,noticeBack(onDismiss=false,inOpenGroup=true))
  assertEquals(NoticeStep.CLOSE,noticeBack(onDismiss=false,inOpenGroup=false))
 }

 @Test fun needsYouBannersStayLonger(){
  assertEquals(10_000L,bannerMs(host("p",1,needs=true)));assertEquals(6_000L,bannerMs(host("e",1)))
 }
 @Test fun aCardAlreadyClearIsNotScrolled(){
  assertEquals(false,needsScroll(100f,300f,1080f,100f,150f))
  assertEquals(true,needsScroll(99f,300f,1080f,100f,150f))
  assertEquals(true,needsScroll(800f,931f,1080f,100f,150f))
 }

 @Test fun dismissingEitherOfTwoGroupedCardsFocusesTheSurvivorEvenWhenOtherRowsRemain(){
  val mail=listOf(app("a1","mail",5),app("a2","mail",3))
  val shown=listOf(app("urgent","mail",6).copy(needsYou=true))+mail+app("b","chat",1)
  val open=setOf("group:app:mail")
  val before=noticeRows(shown,open)
  for((dismissed,survivor) in listOf("a1" to "a2","a2" to "a1")){
   val after=noticeRows(shown.filter{it.key!=dismissed},open)
   assertEquals(survivor,focusAfterDismiss(before,after,before.first{it.key==dismissed}))
  }
 }
}
