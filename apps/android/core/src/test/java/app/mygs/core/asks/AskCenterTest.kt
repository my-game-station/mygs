package app.mygs.core.asks

import app.mygs.core.panel.PanelReply
import app.mygs.core.settings.AppLanguage
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import app.mygs.core.panel.PageFeature

class AskCenterTest {
 private val fixture=generateSequence(File(System.getProperty("user.dir")).absoluteFile){it.parentFile}
  .map{File(it,"core/page/tests/fixtures/asks-served.json")}.first{it.isFile}.readText()
 private val served=parseAsks(PanelReply(200,fixture))!!
 private fun raw(i:Int)=JSONObject(fixture).getJSONArray("asks").getJSONObject(i)
 private val GAME="0".repeat(63)+"1"

 private val hosts=mutableListOf("den" to "Den")
 /** Each host's open questions now, as JSON. */
 private val lists=mutableMapOf<String,List<JSONObject>>("den" to emptyList())
 private val calls=mutableListOf<Triple<String,String,JSONObject?>>()
 private var answer:(JSONObject)->PanelReply? ={PanelReply(200,"""{"done":"ok"}""")}
 private var playing=false
 private val kept=mutableListOf<List<String>>()
 private val taken=mutableListOf<Answered.Done>()
 private var cues=0
 private val timers=mutableListOf<()->Unit>()
 private var before:PanelReply?=PanelReply(200,"{}")
 private var started=0
 private val work=ArrayDeque<()->Unit>()
 private fun center(seen:List<String> = emptyList())=AskCenter({h,m,p,b,_->
  calls+=Triple("$m $h",p,b)
  if(p.endsWith("/launch"))before else if(m=="GET")lists[h]?.let{PanelReply(200,JSONObject().put("asks",JSONArray(it)).toString())} else answer(b!!)
 },{hosts},{work.addLast(it)},{it()},{playing},seen,{kept+=it},{_,d->taken+=d},{cues++},{_,b->timers+=b})
 private val c=center()
 private fun run(){while(work.isNotEmpty())work.removeFirst()()}
 private fun read(center:AskCenter=c){center.refresh();run()}
 /** The app is running and has read its host; then [asks] are open. */
 private fun later(vararg asks:JSONObject){read();lists["den"]=asks.toList();read()}
 private fun usb()=raw(3)
 private fun extra()=raw(0)
 private fun JSONObject.with(k:String,v:Any?)=JSONObject(toString()).put(k,v)
 private fun toasted()=(c.toast as? AskToast.Question)?.ask?.ask?.question?.id

 @Test fun reads_the_served_fixture(){
  assertEquals(4,served.size)
  val (extra,runtime,pick,usb)=served
  assertEquals(AskForm.WINDOW,extra.form);assertEquals("59 MB from the publisher.",extra.question!!.body);assertEquals(0,extra.question!!.first)
  assertEquals(AskRole.SAFE,extra.question!!.choices[0].role);assertEquals(AskRole.NORMAL,extra.question!!.choices[1].role)
  assertTrue(runtime.hold);assertTrue(runtime.question!!.choices[1].locked);assertFalse(runtime.inPlace)
  assertEquals("Home",pick.question!!.items.single().value);assertEquals(AskRole.DANGER,pick.question!!.choices[3].role)
  assertTrue(usb.inPlace);assertNull(usb.game)
  assertEquals("an unchanged question redraws nothing",usb,parseAsk(raw(3)))
 }

 @Test fun an_unknown_role_is_danger_and_never_has_focus(){
  val q=extra().getJSONObject("question");q.getJSONArray("choices").getJSONObject(0).put("role","reckless")
  val ask=parseAsk(extra().put("question",q).put("present","toast"))!!
  assertEquals(AskRole.DANGER,ask.question!!.choices[0].role)
  assertEquals(1,ask.question!!.first);assertFalse(ask.inPlace)
 }

 @Test fun an_unknown_form_opens_and_an_unknown_description_stays_on_its_host(){
  assertEquals(AskForm.TOAST_OPEN,parseAsk(usb().put("present","hologram"))!!.form)
  // Something to fill in this app does not know, or no question at all: it is answered on the host.
  val q=raw(2).getJSONObject("question");q.getJSONArray("items").getJSONObject(0).put("kind","hologram")
  val unknown=parseAsk(raw(2).put("question",q))!!
  assertNull(unknown.question);assertFalse(unknown.onHost)
  val locked=parseAsk("""{"id":"x","revision":1,"created":1,"hold":false,"mine":true,"locked":"Den"}""")!!
  assertNull(locked.question);assertTrue(locked.onHost);assertNull(locked.form)
  assertNull(parseAsk("nope"));assertNull(parseAsk("""{"id":"x"}"""))
 }

 @Test fun answers_with_the_revision_and_values_it_showed_in_the_apps_language(){
  val pick=served[2]
  val b=answerBody(pick,"one")
  assertEquals(listOf("en",1,"one","Home"),listOf(b.get("locale"),b.get("revision"),b.get("choice"),b.getJSONObject("values").get("name")))
  assertEquals("Den",answerBody(pick,"one",mapOf("name" to "Den")).getJSONObject("values").getString("name"))
  assertFalse(answerBody(served[3],"allow").has("values"))
  try{AppLanguage.tag="ar";read();assertEquals("ar",calls.last().third!!.getString("locale"))}finally{AppLanguage.tag="en"}
 }

 @Test fun an_old_host_asks_nothing(){
  assertEquals(emptyList<Ask>(),parseAsks(PanelReply(404,"""{"error":"not-found"}""")))
  assertEquals(emptyList<Ask>(),parseAsks(PanelReply(400,"""{"error":"invalid feature request"}""")))
  // A host that has questions and could not say keeps what is shown.
  for(r in listOf(null,PanelReply(500,"""{"error":{"code":"storage"}}"""),PanelReply(400,"""{"error":{"code":"invalid-request"}}"""),PanelReply(200,"nope")))assertNull(parseAsks(r))
 }

 @Test fun a_question_shows_once_as_its_host_says(){
  later(usb())
  assertEquals("usb",toasted());assertNull(c.window)
  c.toastLeft();assertNull(c.toast);assertEquals("the question stays",1,c.waiting)
  read();assertNull("not again",c.toast)
  // Nor after the app starts again.
  val again=center(kept.last());read(again);assertNull(again.toast);assertEquals(1,again.waiting)
 }

 @Test fun what_this_device_just_started_opens_a_window(){
  later(extra())
  assertEquals("extra-files",c.window!!.ask.question!!.id);assertNull(c.toast)
  c.closeWindow();read();assertNull("closed is no answer, and it does not come back by itself",c.window);assertEquals(1,c.waiting)
  assertTrue(calls.none{it.first.startsWith("POST")})
 }

 @Test fun another_devices_question_never_opens_a_window(){
  later(extra().with("mine",false).with("present","toast_open"))
  assertNull(c.window);assertEquals("extra-files",toasted())
 }

 @Test fun a_window_already_open_when_the_app_started_is_a_toast(){
  lists["den"]=listOf(extra());read()
  assertNull(c.window);assertEquals("extra-files",toasted())
 }

 @Test fun toasts_come_one_at_a_time_and_the_oldest_first(){
  later(usb().with("id","b").with("created",2),usb().with("id","a").with("created",1))
  assertEquals("a",(c.toast as AskToast.Question).ask.ask.id)
  c.toastLeft();assertEquals("b",(c.toast as AskToast.Question).ask.ask.id)
  c.toastLeft();assertNull(c.toast)
  assertEquals("the list has the newest first",listOf("b","a"),c.open.map{it.ask.id})
 }

 @Test fun nothing_shows_while_this_device_or_the_host_plays(){
  playing=true;later(usb());assertNull(c.toast)
  playing=false;lists["den"]=listOf(usb().with("hold",true));read();assertNull(c.toast);assertEquals(1,c.waiting)
  lists["den"]=listOf(usb());read();assertEquals("usb",toasted())
  playing=true;read();assertNull("a stream that starts clears it",c.toast)
 }

 @Test fun a_question_that_is_only_listed_never_shows_by_itself(){
  val q=usb();q.remove("present");later(q)
  assertNull(c.toast);assertNull(c.window);assertEquals(1,c.waiting)
 }

 @Test fun an_answer_closes_the_question_and_goes_once(){
  later(usb());val a=c.open.single()
  answer={lists["den"]=emptyList();PanelReply(200,"""{"done":"kept","message":"Saves kept on Den"}""")}
  c.answer(a,"allow");c.answer(a,"allow");assertTrue(c.sending(a));run()
  assertEquals(1,calls.count{it.first=="POST den"})
  assertEquals("$ASKS/${a.ask.id}/answer",calls.first{it.first=="POST den"}.second)
  assertNull(c.toast);assertEquals(0,c.waiting);assertFalse(c.sending(a))
  assertEquals("Saves kept on Den",taken.single().message)
 }

 @Test fun ask_answered_closes_quietly(){
  for((status,code) in listOf(409 to "ask-answered",410 to "ask-unknown")){
   lists["den"]=emptyList();read();lists["den"]=listOf(extra().with("id",code));read()
   assertNotNull(c.window)
   answer={lists["den"]=emptyList();PanelReply(status,"""{"error":{"code":"$code"},"message":"x"}""")}
   c.answer(c.window!!,"no");run()
   assertNull(c.window);assertEquals(0,cues)
  }
  assertTrue(taken.isEmpty())
 }

 @Test fun a_refusal_keeps_the_question_and_says_why(){
  later(extra());val a=c.window!!
  for((reply,text) in listOf(PanelReply(403,"""{"error":{"code":"remote-install-off"}}""") to "Installing from other devices is off on Den.",
   PanelReply(409,"""{"error":{"code":"action-failed"}}""") to "The action did not finish",null to "The host did not answer")){
   answer={reply};c.answer(a,"yes");run()
   assertEquals(text,c.error(a));assertEquals(a.key,c.window!!.key)
  }
  assertEquals(3,cues)
  answer={null};c.answer(a,"yes");assertNull("a new try takes the old reason away",c.error(a));run()
 }

 @Test fun a_changed_question_is_read_and_shown_again(){
  later(extra())
  answer={lists["den"]=listOf(extra().with("revision",2));PanelReply(409,"""{"error":{"code":"ask-changed"}}""")}
  c.answer(c.window!!,"yes");run()
  assertEquals(2,c.window!!.ask.revision);assertNull(c.error(c.window!!))
 }

 @Test fun a_follow_up_takes_its_place(){
  later(usb())
  // The host keeps the id and raises the revision.
  val next=extra().with("id",usb().getString("id")).with("revision",3)
  answer={lists["den"]=listOf(next);PanelReply(200,JSONObject().put("done","asked").put("next",next).toString())}
  c.answer(c.open.single(),"allow");run()
  assertEquals("extra-files",c.window!!.ask.question!!.id);assertEquals(3,c.window!!.ask.revision);assertNull(c.toast);assertEquals(1,c.waiting)
  c.closeWindow();read();assertNull("not again by itself",c.window)
 }

 @Test fun an_answer_its_host_asks_again_about_opens_again(){
  later(extra())
  answer={lists["den"]=listOf(extra().with("revision",5));PanelReply(200,"""{"done":"upload-failed"}""")}
  c.answer(c.window!!,"yes");run()
  assertEquals(5,c.window!!.ask.revision)
 }

 @Test fun a_read_sent_before_the_answer_does_not_bring_it_back(){
  later(usb());val a=c.open.single()
  answer={lists["den"]=emptyList();PanelReply(200,"""{"done":"ok"}""")}
  c.answer(a,"allow")
  // The answer runs first; the read's reply, made before it, still lists the question and arrives after.
  c.refresh();val send=work.removeFirst();val slow=work.removeFirst()
  val now=lists["den"]!!;send();lists["den"]=now;slow()
  assertEquals("not listed from the old reply",0,c.waiting)
  lists["den"]=emptyList();run();assertEquals(0,c.waiting)
 }

 @Test fun a_question_answered_elsewhere_closes_here(){
  later(extra());assertNotNull(c.window)
  lists["den"]=emptyList();read();assertNull(c.window);assertEquals(0,c.waiting)
 }

 @Test fun play_and_uninstall_open_a_question_closed_before(){
  later(extra());c.closeWindow()
  c.askAbout("den",GAME);run()
  assertEquals("extra-files",c.window!!.ask.question!!.id)
  // Another device's question about the game is not this Play's.
  c.closeWindow();lists["den"]=listOf(extra().with("mine",false).with("present","toast_open"));c.askAbout("den",GAME);run();assertNull(c.window)
  assertEquals("extra-files",c.about("den",GAME)!!.ask.question!!.id);assertNull(c.about("den","f".repeat(64)))
 }

 private fun asked(ask:JSONObject){lists["den"]=listOf(ask);before=PanelReply(200,JSONObject().put("ask",ask).toString())}
 private fun play(){c.beforePlay("den",GAME){started++};run()}

 @Test fun play_with_nothing_to_ask_starts_at_once(){
  read()
  // Nothing to ask, a failure, no answer, a host from before questions, one only the host may answer, and one with every answer locked here.
  for(r in listOf(PanelReply(200,"{}"),PanelReply(500,"""{"error":{"code":"storage"}}"""),null,PanelReply(404,"{}"),
   PanelReply(200,"""{"ask":{"id":"x","revision":1,"created":1,"hold":false,"mine":true,"locked":"Den"}}"""),
   PanelReply(200,JSONObject().put("ask",extra().apply{remove("present")}).toString()))){before=r;started=0;play();assertEquals("$r",1,started);assertNull(c.window)}
  val sent=calls.first{it.second=="$ASKS/launch"};assertEquals("POST den",sent.first);assertEquals(GAME,sent.third!!.getString("game"));assertEquals("en",sent.third!!.getString("locale"))
 }

 @Test fun play_waits_for_its_question_and_goes_on_after_an_answer(){
  read();asked(extra());play()
  assertEquals(0,started);assertEquals("extra-files",c.window!!.ask.question!!.id);assertTrue(c.starting("den",GAME))
  c.beforePlay("den",GAME){started+=10};read();assertEquals("a second press waits with the first",0,started)
  // The host says Play too: it still starts once.
  answer={lists["den"]=emptyList();PanelReply(200,"""{"done":"ok","then":"play"}""")}
  c.answer(c.window!!,"yes");run()
  assertEquals(1,started);assertFalse(taken.single().play);assertNull(c.window);assertFalse(c.starting("den",GAME))
 }

 @Test fun play_goes_on_after_the_question_that_follows(){
  read();asked(extra());play()
  val next=extra().with("revision",3);answer={lists["den"]=listOf(next);PanelReply(200,JSONObject().put("done","asked").put("next",next).toString())}
  c.answer(c.window!!,"no");run()
  assertEquals(0,started);assertEquals(3,c.window!!.ask.revision);assertTrue(c.starting("den",GAME))
  answer={lists["den"]=emptyList();PanelReply(200,"""{"done":"ok"}""")}
  c.answer(c.window!!,"no");run();assertEquals(1,started)
 }

 @Test fun play_goes_on_after_back_and_when_it_is_answered_elsewhere(){
  read();asked(extra());play();c.closeWindow()
  assertEquals(1,started);assertEquals("it stays open",1,c.waiting);assertTrue(calls.none{it.second.endsWith("/answer")})
  asked(extra().with("id","b"));play();assertEquals(1,started)
  lists["den"]=emptyList();read();assertEquals(2,started)
 }

 @Test fun a_refused_answer_before_play_shows_why_and_waits(){
  read();asked(extra());play()
  answer={PanelReply(403,"""{"error":{"code":"remote-install-off"}}""")};c.answer(c.window!!,"yes");run()
  assertEquals(0,started);assertNotNull(c.error(c.window!!))
  c.closeWindow();assertEquals(1,started)
 }

 @Test fun play_starts_when_the_ask_takes_too_long(){
  read();asked(extra());c.beforePlay("den",GAME){started++}
  // The regular read and another window closing are no answer to it.
  val slow=work.removeFirst();lists["den"]=emptyList();read();c.closeWindow();assertEquals(0,started);assertTrue(c.starting("den",GAME))
  lists["den"]=listOf(extra());work.addLast(slow)
  timers.single()();assertEquals(1,started)
  run();assertEquals("the late reply starts nothing more",1,started);assertNull("and opens nothing",c.window)
  // The clock of a Play whose question came in time does nothing.
  asked(extra().with("id","b"));play();timers.last()();assertEquals(1,started);assertNotNull(c.window)
 }

 @Test fun going_elsewhere_drops_the_play_that_waits(){
  read();asked(extra());play();c.leave()
  assertNull(c.window);assertFalse(c.starting("den",GAME));assertEquals(0,started);assertEquals("it stays open",1,c.waiting)
  // Before the host replied, too.
  asked(extra().with("id","b"));c.beforePlay("den",GAME){started++};c.leave();run();timers.last()()
  assertEquals(0,started);assertNull(c.window)
 }

 @Test fun a_waiting_play_never_starts_over_what_plays_since(){
  read();asked(extra())
  // Another game streams when the time runs out, and when the reply comes late.
  c.beforePlay("den",GAME){started++};playing=true;timers.last()();run()
  playing=false;c.beforePlay("den",GAME){started++};playing=true;run()
  assertEquals(0,started);assertNull(c.window);assertFalse(c.starting("den",GAME))
  playing=false;timers.last()();read()
  assertEquals("nor once that ended",0,started);assertNotNull("its question was never shown, so it shows now",c.window)
  // Its question is open and a stream begins some other way.
  c.closeWindow();asked(extra().with("id","b"));play();assertTrue(c.starting("den",GAME))
  playing=true;c.show();playing=false;read();assertEquals(0,started)
  // The host says Play again to an answer that took its time.
  lists["den"]=emptyList();read();later(extra().with("id","d"))
  answer={playing=true;lists["den"]=emptyList();PanelReply(200,"""{"done":"ok","then":"play"}""")}
  c.answer(c.window!!,"yes");run();assertFalse(taken.last().play)
 }

 @Test fun another_play_takes_the_place_of_the_one_that_waits(){
  read();var other=0
  c.beforePlay("den",GAME){started++};c.beforePlay("den","f".repeat(64)){other++}
  assertFalse(c.starting("den",GAME));timers.forEach{it()};run()
  assertEquals(0,started);assertEquals(1,other)
 }

 @Test fun a_waiting_play_is_dropped_when_the_app_or_its_host_goes_away(){
  read();asked(extra());play();c.dropPlay()
  assertNotNull("the question stays on screen",c.window)
  lists["den"]=emptyList();read();assertEquals("answered elsewhere meanwhile",0,started)
  asked(extra().with("id","b"));play();hosts.clear();read()
  assertNull(c.window);assertFalse(c.starting("den",GAME))
  hosts+="den" to "Den";read();c.closeWindow();assertEquals(0,started)
  // Before its reply, too.
  c.beforePlay("den",GAME){started++};hosts.clear();timers.last()();run();assertEquals(0,started)
 }

 @Test fun a_question_only_its_host_answers_is_listed_before_the_game_starts(){
  read();before=PanelReply(200,"""{"ask":{"id":"x","revision":1,"created":1,"hold":false,"mine":true,"locked":"Den"}}""")
  var listed=0;c.beforePlay("den",GAME){started++;listed=c.waiting};run()
  assertEquals(1,started);assertEquals(1,listed);assertNull(c.window)
 }

 @Test fun a_question_asked_again_shows_again_also_when_the_reply_was_lost(){
  later(extra())
  // The host still works on the answer when this device gives up waiting: the question is not listed.
  answer={lists["den"]=emptyList();null}
  c.answer(c.window!!,"yes");run();assertNull(c.window)
  lists["den"]=listOf(extra().with("revision",3));read()
  assertEquals(3,c.window!!.ask.revision)
  // A newer revision of the one on screen takes its place, and does not come back once closed.
  lists["den"]=listOf(extra().with("revision",4));read();assertEquals(4,c.window!!.ask.revision)
  c.closeWindow();read();assertNull(c.window)
 }

 @Test fun a_read_that_failed_is_tried_again_at_the_next_round(){
  val r=Reads();r.front();r.down=true;lists["den"]=listOf(usb())
  assertEquals(1,r.of(ASKS,r.ticks(1)));assertEquals(0,r.asks.waiting)
  r.down=false;assertEquals(1,r.of(ASKS,r.ticks(1)));assertEquals(1,r.asks.waiting);assertEquals(0,r.of(ASKS,r.ticks(2)))
 }

 @Test fun a_question_asked_between_the_first_two_reads_is_found(){
  val r=Reads();r.reads.front();work.removeFirst()()
  lists["den"]=listOf(usb());run();assertEquals(1,r.asks.waiting)
 }

 @Test fun an_answer_the_person_did_not_wait_for_starts_and_opens_nothing(){
  val again=PanelReply(200,"""{"done":"ok","then":"play"}""")
  for((i,left) in listOf<()->Unit>({c.closeWindow()},{c.leave()},{c.dropPlay()}).withIndex()){
   lists["den"]=emptyList();read();later(extra().with("id","a$i"))
   answer={lists["den"]=emptyList();again};c.answer(c.window!!,"yes");left();run()
   assertFalse("$i",taken.last().play)
   // The question that follows waits in the list.
   later(extra().with("id","n$i"));val next=extra().with("id","n$i").with("revision",3)
   answer={lists["den"]=listOf(next);PanelReply(200,JSONObject().put("done","asked").put("next",next).toString())}
   c.answer(c.window!!,"yes");c.closeWindow();left();run()
   assertNull("$i",c.window);assertNull(c.toast);assertEquals(1,c.waiting)
  }
  // Answered in the list, with no window: closing the list is no leaving, going Home is.
  for((leaves,plays) in listOf(false to true,true to false)){
   lists["den"]=emptyList();read();later(usb().with("id","l$leaves"));c.openList()
   answer={lists["den"]=emptyList();again};c.answer(c.open.single(),"allow");c.closeList();if(leaves)c.leave();run()
   assertEquals(plays,taken.last().play)
  }
 }

 @Test fun an_answer_before_play_that_was_left_starts_nothing(){
  read();asked(extra());play()
  answer={lists["den"]=emptyList();PanelReply(200,"""{"done":"ok","then":"play"}""")}
  c.answer(c.window!!,"yes");c.leave();run()
  assertEquals(0,started);assertFalse(taken.last().play)
  // Back is no leaving here: the pressed Play goes on, once.
  asked(extra().with("id","b"));play();c.answer(c.window!!,"yes");c.closeWindow();run()
  assertEquals(1,started);assertFalse(taken.last().play)
 }

 @Test fun a_read_while_the_host_works_on_an_answer_is_no_leaving(){
  later(extra())
  answer={lists["den"]=emptyList();PanelReply(200,"""{"done":"ok","then":"play"}""")}
  c.answer(c.window!!,"yes");val send=work.removeFirst()
  // Not listed meanwhile, so its window is gone; nobody closed it.
  lists["den"]=emptyList();read();assertNull(c.window)
  send();run();assertTrue(taken.last().play)
 }

 @Test fun every_online_host_is_in_one_list_and_an_offline_one_leaves(){
  hosts+="box" to "Box";lists["box"]=listOf(usb().with("id","x").with("created",9e14.toLong()));lists["den"]=listOf(usb());read()
  assertEquals(listOf("Box","Den"),c.open.map{it.host});assertEquals(2,c.waiting)
  hosts.removeAt(1);read();assertEquals(listOf("Den"),c.open.map{it.host})
  // One that does not answer keeps what it said.
  lists.remove("den");read();assertEquals(1,c.waiting)
 }

 @Test fun a_join_request_is_a_toast_that_opens_the_numbers_and_waits(){
  val j=JoinAsk("r","Pixel 9 wants to join the Home group","Home group")
  c.joins(j);assertEquals(AskToast.Join(j),c.toast);assertEquals(1,c.waiting)
  c.openNumbers();assertTrue(c.numbers);assertNull(c.toast)
  c.closeNumbers();assertFalse(c.numbers);assertNull("not again",c.toast);assertEquals(1,c.waiting)
  c.joins(j.copy());assertNull(c.toast)
  c.openNumbers();c.joins(null);assertFalse("over, so its numbers close",c.numbers);assertEquals(0,c.waiting)
 }

 @Test fun the_open_list_takes_the_toasts_place(){
  later(usb());c.openList();assertNull(c.toast)
  lists["den"]=listOf(usb(),usb().with("id","b"));read();assertNull("it is in the list",c.toast)
  c.closeList();assertNull("and was seen there",c.toast);assertEquals(2,c.waiting)
 }

 /** The hosts' two lists as one app reads them, with every request counted. */
 private inner class Reads{
  val sent=mutableListOf<String>();val etags=mutableListOf<String?>()
  var tag:String?=null;var updated=1L
  var down=false
  val call:PageFeature={h,m,p,_,e->
   sent+="$m $h $p"
   if(p==ASKS&&down)null else if(p==ASKS)PanelReply(200,JSONObject().put("asks",JSONArray(lists[h].orEmpty())).toString())
   else{etags+=e;if(tag!=null&&e==tag)PanelReply(304,"") else PanelReply(200,JSONObject().put("items",JSONArray(lists[h].orEmpty().filter{!it.has("locked")}.map{
    JSONObject().put("id","n"+it.getString("id")).put("kind","needs_owner").put("title","q").put("created",1).put("updated",updated).put("ask",it.getString("id"))})).toString(),tag)}
  }
  val asks=AskCenter(call,{hosts},{work.addLast(it)},{it()},{playing})
  val notices=HostNotices(call,{hosts},{work.addLast(it)},{it()}){asks.refresh(it)}
  val reads=AskReads(asks,notices){playing}
  fun front(){reads.front();run()}
  /** The requests of so many rounds. */
  fun ticks(n:Int):List<String>{sent.clear();repeat(n){reads.tick();run()};return sent.toList()}
  fun of(what:String,all:List<String> = sent)=all.count{it.endsWith(what)}
 }

 @Test fun an_idle_minute_is_six_requests_for_each_host(){
  hosts+="box" to "Box";lists["box"]=listOf(usb())
  val r=Reads();r.front()
  assertEquals("coming to the front reads both lists of each host, and the questions again where the first notifications name one",5,r.sent.size);assertEquals(1,r.asks.waiting)
  val minute=r.ticks((60_000/AskReads.EVERY_MS).toInt())
  assertEquals("a waiting question costs nothing more",12,minute.size);assertEquals(12,r.of("/notifications",minute))
 }

 @Test fun questions_are_read_only_when_the_notifications_name_others(){
  val r=Reads();r.front();r.ticks(3)
  lists["den"]=listOf(usb());assertEquals(1,r.of(ASKS,r.ticks(1)));assertEquals(1,r.asks.waiting);assertNotNull(r.asks.toast)
  assertEquals(0,r.of(ASKS,r.ticks(3)))
  // Asked anew under the same id, then answered elsewhere.
  r.updated=2;assertEquals(1,r.of(ASKS,r.ticks(1)))
  lists["den"]=emptyList();assertEquals(1,r.of(ASKS,r.ticks(1)));assertEquals(0,r.asks.waiting)
 }

 @Test fun a_question_held_by_a_game_shows_once_the_game_ends(){
  lists["den"]=listOf(usb().with("hold",true));val r=Reads();r.front();assertNull(r.asks.toast)
  assertEquals("no notification tells that a game ended",2,r.of(ASKS,r.ticks(2)))
  lists["den"]=listOf(usb());r.ticks(1);assertNotNull(r.asks.toast);assertEquals(0,r.of(ASKS,r.ticks(2)))
 }

 @Test fun a_host_that_comes_online_later_is_read_once(){
  val r=Reads();r.front();hosts+="box" to "Box";lists["box"]=listOf(usb())
  assertEquals("and again as its first notifications name one",2,r.ticks(1).count{it=="GET box $ASKS"});assertEquals(1,r.asks.waiting);assertEquals(0,r.of(ASKS,r.ticks(3)))
 }

 @Test fun nothing_is_read_during_play(){
  val r=Reads();r.front();playing=true
  assertEquals(emptyList<String>(),r.ticks(6));r.sent.clear();r.front();assertEquals(emptyList<String>(),r.sent)
 }

 @Test fun an_unchanged_list_is_asked_for_by_its_etag(){
  lists["den"]=listOf(usb());val r=Reads();r.tag="v1";r.front();r.ticks(2)
  assertEquals(listOf(null,"v1","v1"),r.etags);assertEquals(1,r.asks.waiting)
  // A host that sends none is asked in full.
  r.tag=null;r.ticks(2);assertEquals(listOf("v1",null),r.etags.takeLast(2))
 }

 @Test fun host_notices_leave_out_questions_and_clear_only_events(){
  val body="""{"items":[{"id":"1","kind":"event","severity":"info","title":"Download finished","body":"","created":5,"updated":5,"count":2,"action":"open_job"},
   {"id":"2","kind":"needs_owner","severity":"warning","title":"Cloud conflict","body":"","created":1,"updated":1,"count":1,"action":null},
   {"id":"3","kind":"needs_owner","severity":"info","title":"Q","body":"","created":9,"updated":9,"count":1,"action":"ask","ask":"q"},
   {"id":"4","kind":"event","severity":"info","title":"x","body":"","created":9,"updated":9,"count":1,"action":"join_controllers"},{"id":7}]}"""
  val sent=mutableListOf<String>()
  val n=HostNotices({_,m,p,_,_->sent+="$m $p";PanelReply(if(m=="GET")200 else 204,body)},{listOf("den" to "Den")},{work.addLast(it)},{it()})
  n.refresh();run()
  assertEquals(listOf("Cloud conflict","Download finished (2)"),n.items.map{it.title})
  n.clear();run()
  assertEquals(listOf("Cloud conflict"),n.items.map{it.title});assertEquals("POST /mygs/v1/notifications/1/dismiss",sent.last())
  n.refresh();run();assertEquals("its host still lists it",listOf("Cloud conflict"),n.items.map{it.title})
 }
}
