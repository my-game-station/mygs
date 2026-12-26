package app.mygs.receiver.tv

import app.mygs.core.library.GameJob
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.asks.parseNotices
import app.mygs.core.asks.AskReads

class NoticesTest {
 private fun n(key:String,time:Long,needs:Boolean=false,host:String?="h")=Notice(key,"PC",key,"",time,needs,null,hostId=host)

 private fun hostNotices(id:String,host:String,json:String)=parseNotices(id,host,json).orEmpty().map(::hostNotice)

 @Test fun hostReplyParses(){
  val json="""{"items":[{"id":"n1","kind":"needs_owner","severity":"warning","title":"Pairing request","body":"Phone","created":1,"updated":5,"count":1,"action":"pair_request"},
   {"id":"n2","kind":"event","severity":"info","title":"Download finished","body":"","created":2,"updated":9,"count":3,"action":null},{"broken":true}]}"""
  val got=hostNotices("h","GamingPc",json)
  assertEquals(2,got.size)
  assertEquals("host:h:n1",got[0].key);assertTrue(got[0].needsYou);assertEquals(NoticeAction.DEVICES,got[0].action);assertEquals(5L,got[0].time)
  assertEquals("Download finished (3)",got[1].title);assertNull(got[1].action);assertEquals("n2",got[1].hostItem)
 }

 @Test fun anAskIsAQuestion(){
  val json="""{"items":[{"id":"n1","kind":"needs_owner","title":"Remove saves too?","created":1,"ask":"q1"},
   {"id":"n2","kind":"event","title":"Download finished","created":2,"ask":null},{"id":"n3","kind":"event","title":"Update finished","created":3}]}"""
  assertEquals(listOf("q1",null,null),hostNotices("h","GamingPc",json).map{it.ask})
 }

 @Test fun aGamePlayingIsNotABellEntry(){
  val json="""{"items":[{"id":"p","kind":"event","severity":"info","title":"GamingPc is playing Hades","created":1,"action":"join_controllers"},
   {"id":"d","kind":"event","severity":"info","title":"Download finished","created":2,"action":"open_job"}]}"""
  assertEquals(listOf("d"),hostNotices("h","GamingPc",json).map{it.hostItem})
 }

 @Test fun badReplyIsEmpty(){assertEquals(emptyList<Notice>(),hostNotices("h","x","<html>"))}

 @Test fun needsYouFirstThenNewestWithoutDismissed(){
  val got=shownNotices(listOf(n("old",1),n("new",9),n("ask",2,needs=true),n("gone",10)),listOf("gone"))
  assertEquals(listOf("ask","new","old"),got.map{it.key})
 }

 @Test fun anAppsNoticeIsNeverHiddenByAnOldDismissal(){
  // Android reuses an app's key for its next post: only Android's own cancel removes it.
  assertEquals(listOf("android:k"),shownNotices(listOf(n("android:k",1,host=null)),listOf("android:k")).map{it.key})
 }

 /** The bell's dot: none with nothing unread, else the most urgent unread notice's colour; a read one counts for nothing. */
 @Test fun dotTakesTheMostUrgentUnread(){
  fun at(key:String,time:Long,level:NoticeLevel)=n(key,time).copy(level=level)
  assertNull(dotLevel(listOf(at("a",5,NoticeLevel.ERROR)),5))
  assertEquals(NoticeLevel.INFO,dotLevel(listOf(at("a",6,NoticeLevel.INFO)),5))
  assertEquals(NoticeLevel.WARNING,dotLevel(listOf(at("a",6,NoticeLevel.INFO),at("b",7,NoticeLevel.WARNING),at("c",1,NoticeLevel.ERROR)),5))
  assertEquals(NoticeLevel.ERROR,dotLevel(listOf(at("a",6,NoticeLevel.WARNING),at("b",7,NoticeLevel.ERROR)),5))
  assertEquals(Tv.Accent,levelColor(NoticeLevel.INFO));assertEquals(Tv.Warn,levelColor(NoticeLevel.WARNING));assertEquals(Tv.Danger,levelColor(NoticeLevel.ERROR))
 }

 @Test fun levelsFromTheHostsSeverityAndAndroidsImportance(){
  assertEquals(NoticeLevel.ERROR,hostLevel("error"));assertEquals(NoticeLevel.WARNING,hostLevel("warning"))
  assertEquals(NoticeLevel.INFO,hostLevel("info"));assertEquals(NoticeLevel.INFO,hostLevel(""))
  assertEquals(NoticeLevel.ERROR,androidLevel("err",3));assertEquals(NoticeLevel.ERROR,androidLevel("alarm",3));assertEquals(NoticeLevel.ERROR,androidLevel(null,5))
  assertEquals(NoticeLevel.WARNING,androidLevel("msg",4));assertEquals(NoticeLevel.INFO,androidLevel("msg",3));assertEquals(NoticeLevel.INFO,androidLevel(null,0))
  val host=hostNotices("h","Host","""{"items":[{"id":"1","kind":"event","severity":"warning","title":"T","created":1}]}""")
  assertEquals(NoticeLevel.WARNING,host.single().level)
 }

 @Test fun actionsMapToScreens(){
  assertEquals(NoticeAction.DOWNLOADS,hostAction("open_job",false))
  assertEquals(NoticeAction.DEVICES,hostAction("pair_request",true))
  assertEquals(NoticeAction.TRY,hostAction("try_controller",false))
  assertNull(hostAction("join_controllers",false))
  // Without a question to draw there is nothing to answer here.
  assertNull(hostAction("ask",true))
  assertNull(hostAction(null,true))
 }

 @Test fun downloadsDotWhileAJobRunsOrWaits(){
  fun job(state:String)=GameJob("download","s","g",state,"","","",null,1.0,0)
  assertEquals(false,downloadsActive(listOf(job("completed"),job("failed"),job("cancelled"),job("paused_by_user"))))
  assertEquals(true,downloadsActive(listOf(job("completed"),job("queued"))))
  assertEquals(true,downloadsActive(listOf(job("running"))))
 }

 @Test fun ageIsShort(){
  assertEquals("now",noticeAge(1000,1000));assertEquals("5 min",noticeAge(0,5*60_000));assertEquals("3 h",noticeAge(0,3*3_600_000));assertEquals("2 d",noticeAge(0,2*86_400_000))
 }

 /** An idle TV asks each host for its notifications every 10 seconds and nothing more: every read goes through the shared round, whose count AskCenterTest pins. */
 @Test fun onlyTheSharedRoundReadsNoticesAndQuestions(){
  assertEquals(10_000L,AskReads.EVERY_MS)
  val source=java.io.File("src/main/java").walkTopDown().filter{it.extension=="kt"}.map{it.name to it.readText()}.toList()
  assertTrue(source.isNotEmpty())
  val own=source.filter{(_,t)->Regex(""""GET","/mygs/v1/(notifications|asks)|asks\.refresh\(\)|hostNotices\.refresh""").containsMatchIn(t)}
  assertEquals(emptyList<String>(),own.map{it.first})
  assertEquals(listOf("Notices.kt"),source.filter{(_,t)->"askReads.tick()" in t}.map{it.first})
 }

 @Test fun noticesThatComeTogetherEachGetABannerInTurn(){
  val q=BannerQueue(5);val both=listOf(n("a",9,needs=true),n("b",8,needs=true),n("old",3,needs=true),n("plain",9))
  assertEquals("a",q.next(both)?.key);assertEquals("the same list still has one","b",q.next(both)?.key);assertNull(q.next(both))
  // While "a" shows, only one that came after it takes its place; "b" waits its turn.
  val again=BannerQueue(5);val a=again.next(both)!!
  assertNull(again.newer(both,a));assertEquals("c",again.newer(both+n("c",12,needs=true),a)?.key);assertEquals("b",again.next(both)?.key)
  // One read in the open list gets none.
  val more=both+n("c",10,needs=true);q.read(more);assertNull(q.next(more))
  assertEquals("d",q.next(more+n("d",11,needs=true))?.key)
 }

 @Test fun aNewVersionOfTheAppIsOneNoticeWithABanner(){
  try{
   TvNotices.post("tv:u1","Cedar","Iron Valley uninstalled")
   TvNotices.update("0.60.0")
   assertEquals("tv:update:0.60.0",BannerQueue(0).next(TvNotices.items.value.filter{it.action!=null})?.key)
   TvNotices.update("0.61.0")
   assertEquals(listOf("tv:u1","tv:update:0.61.0"),TvNotices.items.value.map{it.key})
   TvNotices.update(null)
   assertEquals(listOf("tv:u1"),TvNotices.items.value.map{it.key})
  }finally{TvNotices.items.value=emptyList()}
 }

 @Test fun aDismissalItsHostNeverHeardIsListedAgain(){
  fun kept(status:Int?):Boolean{var kept=false;dismissOnHost({status}){kept=true};return kept}
  assertEquals(listOf(true,true,true),listOf(null,500,403).map(::kept))
  assertEquals("taken, or no longer there",listOf(false,false),listOf(204,404).map(::kept))
 }

}
