package app.mygs.receiver.tv

import app.mygs.core.asks.AskCenter
import app.mygs.core.asks.AskToast
import app.mygs.core.asks.JoinAsk
import app.mygs.core.group.GroupStatus
import app.mygs.core.group.GroupView
import app.mygs.core.group.Me
import app.mygs.core.group.Screen
import app.mygs.core.library.Game
import app.mygs.core.library.mergeTitles
import app.mygs.core.panel.PanelReply
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.library.HostView
import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.HostStatus
import app.mygs.core.asks.parseAsk
import app.mygs.core.asks.HostAsk

class QuestionsTest {
 private var served=emptyList<JSONObject>()
 private var answers=0
 private var playing=false
 private val asks=AskCenter({_,method,_,_,_->
  if(method=="GET")PanelReply(200,JSONObject().put("asks",JSONArray(served)).toString()) else {answers++;served=emptyList();PanelReply(200,"""{"done":"ok"}""")}
 },{listOf("h" to "GamingPc")},{it()},{it()},{playing})
 private fun ask(id:String,present:String="toast",created:Long=1,mine:Boolean=false,game:String?=null)=JSONObject().put("id",id).put("revision",1).put("created",created)
  .put("mine",mine).put("present",present).put("game",game).put("question",JSONObject().put("title",id).put("choices",JSONArray("""[{"id":"no","label":"No","default":true},{"id":"yes","label":"Yes"}]""")))
 /** The app runs and has read its host; then [now] are open. */
 private fun later(vararg now:JSONObject){asks.refresh();served=now.toList();asks.refresh()}
 private fun notice(key:String,needs:Boolean=false,ask:String?=null,time:Long=1)=Notice(key,"PC",key,"",time,needs,null,hostId="h",ask=ask)

 @Test fun back_leaves_it_open(){
  later(ask("saves","window",mine=true))
  assertNotNull(asks.window)
  // What is open inside the window closes first.
  val inside=TvNav();var list=true
  inside.onBack={list.also{list=false}}
  windowBack(inside,asks::closeWindow);assertNotNull(asks.window)
  windowBack(inside,asks::closeWindow);assertNull(asks.window)
  assertEquals("closed is no answer",0,answers);assertEquals(1,asks.open.size)
 }

 @Test fun the_saves_question_opens_again_after_the_panel_closed(){
  later(ask("saves","window",mine=true,game="g"))
  asks.closeWindow();asks.refresh();assertNull(asks.window)
  asks.askAbout("h","g");assertEquals("saves",asks.window!!.ask.id)
 }

 @Test fun nothing_shows_during_a_stream(){
  later(ask("usb"));assertNotNull(asks.toast)
  playing=true;asks.show();assertNull(asks.toast)
  served=listOf(ask("usb"),ask("saves","window",mine=true));asks.refresh()
  assertNull(asks.toast);assertNull(asks.window)
  playing=false;asks.show();assertEquals("shown once the stream ended","saves",asks.window!!.ask.id)
 }

 @Test fun a_toast_leaves_and_the_question_stays(){
  later(ask("usb"))
  asks.toastLeft();assertNull(asks.toast)
  val rows=noticeRows(emptyList(),emptySet(),asks.join,asks.open)
  assertEquals(listOf("ask:h:usb"),rows.map{it.key})
  assertEquals(emptyList<Notice>(),dismissedBy(rows.single()))
 }

 @Test fun a_hidden_toasts_time_does_not_run(){
  val t=ToastTime(10_000)
  assertEquals(10_000L,t.left("a",true,0))
  assertNull(t.left("a",false,4_000))
  assertEquals("only its 4 seconds on screen count",6_000L,t.left("a",true,60_000))
  assertEquals("the next one starts anew",10_000L,t.left("b",true,61_000))
  assertNull(t.left(null,true,62_000))
 }

 @Test fun a_questions_notice_is_not_listed_twice(){
  assertEquals(listOf("plain"),shownNotices(listOf(notice("asked",needs=true,ask="q1"),notice("plain")),emptyList()).map{it.key})
 }

 @Test fun questions_come_first_then_needs_you_then_groups(){
  later(ask("old",created=1),ask("new",created=2))
  val shown=shownNotices(listOf(notice("e1",time=8),notice("e2",time=9),notice("pair",needs=true)),emptyList())
  assertEquals(listOf("join:r","ask:h:new","ask:h:old","pair","group:host:h"),noticeRows(shown,emptySet(),JoinAsk("r","",""),asks.open).map{it.key})
 }

 @Test fun an_answer_gives_focus_to_the_next_card(){
  later(ask("a",created=2),ask("b",created=1))
  val before=noticeRows(listOf(notice("e")),emptySet(),null,asks.open)
  val after=noticeRows(listOf(notice("e")),emptySet(),null,asks.open.drop(1))
  assertEquals("ask:h:b",focusHeir(before,after,"ask:h:a"))
  assertEquals("the last question's place goes to the event","e",focusHeir(after,noticeRows(listOf(notice("e")),emptySet()),"ask:h:b"))
  assertEquals("another one's answer moves nothing","ask:h:b",focusHeir(before,after,"ask:h:b"))
  assertNull("nothing left: the empty line",focusHeir(noticeRows(emptyList(),emptySet(),null,asks.open.take(1)),emptyList(),"ask:h:a"))
  assertNull(focusHeir(before,after,null))
 }

 @Test fun held_back_reaches_the_list_only_with_a_toast(){
  assertTrue(holdOpensList(toast=true,overlay=false))
  assertFalse(holdOpensList(toast=false,overlay=false));assertFalse(holdOpensList(toast=true,overlay=true))
  // Select: on the top pages always, on a game's page for the toast that names it.
  assertTrue(selectOpensList(home=true,toast=false,overlay=false));assertTrue(selectOpensList(home=false,toast=true,overlay=false))
  assertFalse(selectOpensList(home=false,toast=false,overlay=false));assertFalse(selectOpensList(home=true,toast=true,overlay=true))
 }

 @Test fun a_toast_waits_under_what_lies_over_it(){
  val nav=TvNav();assertTrue(bannerRoom(nav))
  nav.noticesOpen=true;assertFalse(bannerRoom(nav));nav.noticesOpen=false
  nav.searchOpen=true;assertFalse(bannerRoom(nav));nav.searchOpen=false
  nav.shortcutsOpen=true;assertFalse(bannerRoom(nav))
 }

 @Test fun the_join_toast_stays_away_on_devices(){
  assertTrue(joinIsOnPage(Route.Home(Tab.DEVICES)))
  assertFalse(joinIsOnPage(Route.Home(Tab.LIBRARY)));assertFalse(joinIsOnPage(Route.Game("g")))
 }

 @Test fun the_group_names_the_request(){
  val screen=Screen.Approving("r","Pixel 9",listOf(1,2,3),null)
  val home=GroupStatus(Me("m","TV","tv"),GroupView("g","Home",emptyList()),emptyList(),null)
  assertEquals(JoinAsk("r","Pixel 9 wants to join the Home group","Home group"),joinAsk(screen,home))
  assertEquals(JoinAsk("r","Pixel 9 wants to pair",""),joinAsk(screen,home.copy(group=null)))
  assertEquals(JoinAsk("i","Join the Home group?","studybook"),joinAsk(Screen.Invited("i","Home","studybook",listOf(1,2,3)),null))
  assertNull(joinAsk(Screen.Alone(),home))
 }

 @Test fun back_closes_the_keyboard_and_then_the_request(){
  val state=JoinRequestState("Home");assertFalse(state.named)
  assertFalse(state.back())
  state.typing=TvEdit("Group name","Home","Save"){}
  assertTrue(state.back());assertNull(state.typing);assertFalse(state.back())
  assertTrue("a member's group has its name",JoinRequestState(null).named)
 }

 @Test fun a_page_error_is_not_replaced_by_the_questions_title(){
  assertEquals("The game could not start",pageLine("The game could not start","Download extra files?"))
  assertEquals("Download extra files?",pageLine(null,"Download extra files?"))
  val cards=shelfStatuses("",null,"The game could not start","The game could not start","Download extra files?")
  assertEquals(listOf("The game could not start" to NoticeLevel.ERROR,"Download extra files?" to NoticeLevel.INFO),cards.map{it.text to it.level})
 }

 @Test fun a_question_lights_the_bell_until_the_list_was_opened(){
  assertEquals(NoticeLevel.INFO,unreadLevel(emptyList(),listOf(6),5));assertNull(unreadLevel(emptyList(),listOf(5),5))
  assertEquals("a more urgent notice keeps its colour",NoticeLevel.ERROR,unreadLevel(listOf(notice("e",time=7).copy(level=NoticeLevel.ERROR)),listOf(6),5))
 }

 @Test fun play_again_finds_the_copy_that_was_asked_about(){
  later(ask("proton",game="g2"))
  fun game(host:String,id:String)=Game(host,id,"Star Forge","star forge",true,true,false,"steam",false,"1")
  val titles=mergeTitles(listOf(HostView(PairedHost("h","GamingPc","192.168.7.3:48200",byteArrayOf(1)),HostStatus.ONLINE,listOf(game("h","g1"),game("h","g2")))))
  assertEquals("g2",copyOf(titles,asks.open.single())!!.second.id)
  assertNull(copyOf(emptyList(),asks.open.single()))
 }

 @Test fun playAsksItsHostFirstOnlyForANewStart(){
  val g=Game("h","1","Portal","portal",true,true,false,"steam",false,"1")
  assertFalse(asksFirst(g,null));assertTrue(asksFirst(g.copy(asks=true),null))
  assertFalse("Resume",asksFirst(g.copy(asks=true,running=true),null));assertFalse("an answered launch question",asksFirst(g.copy(asks=true),"cloud-local"))
 }

 /** Play of A waits for its question; B, which asks nothing, streams by then. */
 @Test fun aPlayThatWaitedNeverStartsOverAnotherGame(){
  var playing=false;val started=mutableListOf<String>();val work=ArrayDeque<()->Unit>();val timers=mutableListOf<()->Unit>();var reply:PanelReply?=PanelReply(200,"{}")
  fun play(id:String)=unlessPlaying({playing}){started+=id}
  val asks=AskCenter({_,_,p,_,_->if(p.endsWith("/launch"))reply else if(p.endsWith("/answer"))PanelReply(200,"""{"done":"ok","then":"play"}""") else null},
   {listOf("h" to "Host")},{work.addLast(it)},{it()},{playing},done={_,d->if(d.play)play("again")},later={_,run->timers+=run})
  fun run(){while(work.isNotEmpty())work.removeFirst()()}
  asks.beforePlay("h","late"){play("late")};playing=true;run();assertEquals("a late reply",emptyList<String>(),started)
  playing=false;asks.beforePlay("h","slow"){play("slow")};playing=true;timers.last()();run();assertEquals("the 6 seconds",emptyList<String>(),started)
  // An answer sent just before the other game began.
  playing=false
  val ask=parseAsk("""{"id":"a","revision":1,"created":1,"present":"window","mine":true,"question":{"id":"q","title":"Q","choices":[{"id":"yes","label":"Yes","default":true},{"id":"no","label":"No"}]}}""")!!
  asks.answer(HostAsk("h","Host",ask),"yes");playing=true;run();assertEquals("an answer that says Play",emptyList<String>(),started)
  // With nothing playing it starts.
  playing=false;asks.beforePlay("h","free"){play("free")};run();assertEquals(listOf("free"),started)
  // Every late start of the app goes this way.
  val app=java.io.File("src/main/java/app/mygs/receiver/tv/TvApp.kt").readText()
  assertTrue("asks.beforePlay(game.hostId,game.id){startLate(" in app);assertTrue("?.let{(title,game)->startLate(title,game)}" in app)
  assertTrue("a Play that asks nothing drops the one that waits","else{asks.leave();startGame(" in app)
 }

 @Test fun aPlayThatWaitsEndsWhenTheAppLeavesTheScreen(){
  val started=mutableListOf<String>();val work=ArrayDeque<()->Unit>();val timers=mutableListOf<()->Unit>()
  val asked="""{"ask":{"id":"a","revision":1,"created":1,"present":"window","mine":true,"question":{"id":"q","title":"Q","choices":[{"id":"yes","label":"Yes","default":true},{"id":"no","label":"No"}]}}}"""
  val hosts=mutableListOf("h" to "Host")
  val asks=AskCenter({_,_,p,_,_->if(p.endsWith("/launch"))PanelReply(200,asked) else PanelReply(200,"""{"asks":[]}""")},{hosts},{work.addLast(it)},{it()},later={_,run->timers+=run})
  fun run(){while(work.isNotEmpty())work.removeFirst()()}
  asks.beforePlay("h","g"){started+="g"};run();assertNotNull(asks.window)
  asks.leave();assertNull(asks.window);assertEquals("it still waits in the list",1,asks.open.size)
  // The TV wakes: answered elsewhere meanwhile, then its host looks offline for a moment.
  asks.refresh();run();hosts.clear();asks.refresh();run();timers.forEach{it()}
  assertEquals(emptyList<String>(),started)
  val stop=java.io.File("src/main/java/app/mygs/receiver/tv/TvActivity.kt").readText().substringAfter("override fun onStop()").substringBefore("super.onStop()")
  assertTrue("app.asks.leave()" in stop)
 }

 @Test fun theScreensaverCountsAnOpenQuestionAsWaiting(){
  val ask=parseAsk("""{"id":"a","revision":1,"created":7,"question":{"id":"q","title":"Remove saves too?","choices":[{"id":"no","label":"No","default":true}]}}""")!!
  val n=askNotice(HostAsk("h","Host",ask))
  assertTrue(n.needsYou);assertEquals("Remove saves too?",n.title);assertEquals(7L,n.time)
 }
}
