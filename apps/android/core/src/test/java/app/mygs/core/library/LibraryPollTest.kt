package app.mygs.core.library

import app.mygs.core.hosts.PairedHost
import app.mygs.core.settings.FakePrefs
import app.mygs.receiver.FeatureResponse
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/** The library poll against fake hosts: what each answer does to the host, and each host's own pace. */
class LibraryPollTest {
 private fun host(n:Int)=byteArrayOf(n.toByte()).let{PairedHost(it.joinToString(""){b->"%02x".format(b)}.padEnd(64,'0'),"Host $n","10.0.0.$n:48189",it)}
 private fun reply(request:String,status:Int,body:String,etag:String?=null):FeatureResponse {
  val id=JSONObject(request).getLong("request_id");val bytes=body.toByteArray()
  val header=JSONObject().put("request_id",id).put("status",status).put("content_type","application/json").put("length",bytes.size).put("etag",etag?:JSONObject.NULL)
  return FeatureResponse.decode("$header\n".toByteArray()+bytes,id)
 }
 private fun model(vararg hosts:PairedHost,call:(PairedHost,String)->FeatureResponse?):Pair<LibraryModel,List<PairedHost>> {
  val store=hosts.toList()
  // One UI thread, as in the app: updates from several polls do not overwrite each other.
  val main=java.util.concurrent.Executors.newSingleThreadExecutor()
  return LibraryModel({store},{it()},{main.execute(it)},call=call) to store
 }
 private fun waitFor(ms:Long,done:()->Boolean):Boolean {
  val end=System.currentTimeMillis()+ms
  while(System.currentTimeMillis()<end){if(done())return true;Thread.sleep(20)}
  return done()
 }

 /** An older host refuses the route, one that is away does not answer: one request each, no second try, nothing shown. */
 @Test fun an_opened_game_is_told_once_and_a_refusal_changes_nothing(){
  val a=host(1);val requests=java.util.concurrent.CopyOnWriteArrayList<JSONObject>()
  for(answer in listOf<(String)->FeatureResponse?>({reply(it,204,"")},{reply(it,404,"{}")},{reply(it,403,"{}")},{null},{error("gone")})){
   requests.clear()
   val (model,_)=model(a){_,request->requests.add(JSONObject(request));answer(request)}
   try{
    val before=model.views
    model.opened(Game(a.id,"c".repeat(64),"Hades","k",true,true,false,"steam",false))
    assertTrue(waitFor(5000){requests.isNotEmpty()});Thread.sleep(100)
    val sent=requests.single();assertEquals("POST",sent.getString("method"));assertEquals("/mygs/v1/games/${"c".repeat(64)}/opened",sent.getString("path"));assertTrue(sent.isNull("body"))
    assertSame(before,model.views)
   }finally{model.close()}
  }
 }

 @Test fun a_page_opened_and_left_at_once_is_heard_in_that_order(){
  val a=host(1);val heard=java.util.concurrent.CopyOnWriteArrayList<String>()
  // The first answer is slow, and a refusal of the second changes nothing.
  val (model,_)=model(a){_,request->val r=JSONObject(request);if(r.getString("path").endsWith("/opened")){if(heard.isEmpty())Thread.sleep(80);heard+=r.getString("method")};reply(request,if(r.getString("method")=="POST")204 else 403,"")}
  try{
   val game=Game(a.id,"c".repeat(64),"Hades","k",true,true,false,"steam",false)
   repeat(3){model.opened(game);model.left(game)}
   assertTrue(waitFor(5000){heard.size==6});assertEquals(List(3){listOf("POST","DELETE")}.flatten(),heard)
  }finally{model.close()}
 }

 @Test fun install_sends_the_registry_store_and_id_to_the_copys_host(){
  val (a,b)=host(1) to host(2)
  val requests=java.util.concurrent.LinkedBlockingQueue<Pair<String,JSONObject>>()
  val (model,_)=model(a,b){host,request->
   requests.add(host.id to JSONObject(request))
   reply(request,400,"{}")
  }
  val body="""{"games":[{"id":"${"a".repeat(64)}","source":"epicgames","source_id":"catalog-id",
   "store":"epic","install_capabilities":["install"]},{"id":"${"b".repeat(64)}","source":"local"}]}"""
  val (games,_)=parseLibrary(b.id,body)
  val (epic,local)=games
  assertEquals("epicgames",epic.source)
  assertEquals("epic",epic.store)
  assertEquals(listOf("install"),epic.installCapabilities)
  assertNull(local.store)
  assertTrue(local.installCapabilities.isEmpty())
  try {
   for(launcher in listOf(null,LAUNCHER_ADD)){
    model.install(epic,launcher){}
    val (host,request)=checkNotNull(requests.poll(5,TimeUnit.SECONDS))
    assertEquals(b.id,host)
    assertEquals("POST",request.getString("method"))
    assertEquals("/mygs/v1/jobs/install",request.getString("path"))
    val sent=request.getJSONObject("body")
    assertEquals("epic",sent.getString("store"))
    assertEquals("catalog-id",sent.getString("id"))
    val keys=sent.keys().asSequence().toSet()
    if(launcher==null)assertEquals(setOf("store","id"),keys)
    else {
     assertEquals(setOf("store","id","launcher"),keys)
     assertEquals(launcher,sent.getString("launcher"))
    }
   }
  }finally{model.close()}
 }

 @Test fun polling_can_start_while_its_first_answer_waits_to_be_shown(){
  val a=host(1)
  val store=listOf(a)
  val pending=java.util.concurrent.LinkedBlockingQueue<()->Unit>()
  val model=LibraryModel({store},{it()},{it()},call={_,request->
   if(JSONObject(request).getString("path")=="/mygs/v1/library")
    reply(request,200,"""{"games":[{"id":"${"a".repeat(64)}","name":"Live"}]}""")
   else null
  },pollUi={pending.add(it)})
  try{
   model.resume()
   val publish=checkNotNull(pending.poll(5,TimeUnit.SECONDS))
   assertFalse(model.views.single().libraryKnown)
   assertTrue(model.titles.isEmpty())
   publish()
   assertTrue(model.views.single().libraryKnown)
   assertEquals("Live",model.titles.single().name)
  }finally{model.close()}
 }

 @Test fun a_paused_library_keeps_no_feature_client_and_so_no_connection(){
  val a=host(1)
  val model=LibraryModel({listOf(a)},{it()},{it()})
  val first=model.client(a.id)
  assertNotNull(first)
  assertNotSame("a client made while paused serves one call",first,model.client(a.id))
  model.close()
 }

 @Test fun a_host_that_does_not_answer_does_not_slow_the_others(){
  val (slow,fast)=host(1) to host(2)
  val release=CountDownLatch(1)
  val asked=ConcurrentHashMap<String,AtomicInteger>()
  val (model,_)=model(slow,fast){h,request->
   val path=JSONObject(request).getString("path")
   // The fast rounds of a download ask for its jobs; the slow host never gets past its library.
   if(path==if(h.id==slow.id)"/mygs/v1/library" else "/mygs/v1/jobs")asked.getOrPut(h.id){AtomicInteger()}.incrementAndGet()
   when {
    h.id==slow.id->{release.await(20,TimeUnit.SECONDS);null}
    path=="/mygs/v1/library"->reply(request,200,"""{"games":[]}""")
    // A download runs: the fast host is asked every ACTIVE_POLL_MS.
    path=="/mygs/v1/jobs"->reply(request,200,"""{"jobs":[{"id":"j1","kind":"install","phase":{"state":"running"}}]}""")
    else->null
   }
  }
  try {
   model.resume()
   assertTrue("the fast host was not asked again while the slow one hung",
    waitFor(LibraryModel.ACTIVE_POLL_MS+3000){(asked[fast.id]?.get()?:0)>=2})
   // The slow host is not asked again while its first poll still runs.
   assertEquals(1,asked[slow.id]?.get())
  }finally{release.countDown();model.close()}
 }

 @Test fun a_library_answer_queued_before_pause_cannot_change_the_view(){
  val a=host(1)
  val posted=java.util.concurrent.LinkedBlockingQueue<()->Unit>()
  val store=listOf(a)
  val model=LibraryModel({store},{it()},{posted.add(it)},call={_,request->
   if(JSONObject(request).getString("path")=="/mygs/v1/library")
    reply(request,200,"""{"games":[]}""","e1")
   else null
  })
  try{
   model.refreshHost(a.id)
   val answer=checkNotNull(posted.poll(5,TimeUnit.SECONDS))
   model.pause()
   answer()
   assertEquals(HostStatus.CHECKING,model.views.single().status)
   assertNull(model.views.single().etag)
  }finally{model.close()}
 }

 @Test fun a_slow_poll_cannot_replace_a_newer_library_answer(){
  val a=host(1)
  val requested=CountDownLatch(1)
  val release=CountDownLatch(1)
  val answered=CountDownLatch(1)
  val calls=AtomicInteger()
  val posted=java.util.concurrent.LinkedBlockingQueue<()->Unit>()
  val store=listOf(a)
  val model=LibraryModel({store},{it()},{posted.add(it)},call={_,request->
   when {
    JSONObject(request).getString("path")!="/mygs/v1/library"->null
    calls.getAndIncrement()==0->{
     requested.countDown()
     check(release.await(5,TimeUnit.SECONDS))
     reply(request,200,"""{"games":[]}""","older").also{answered.countDown()}
    }
    else->reply(request,200,"""{"games":[]}""","newer")
   }
  })
  try{
   model.refreshHost(a.id)
   assertTrue(requested.await(5,TimeUnit.SECONDS))
   model.refreshHost(a.id)
   repeat(2){checkNotNull(posted.poll(5,TimeUnit.SECONDS)).invoke()}
   assertEquals("newer",model.views.single().etag)
   release.countDown()
   assertTrue(answered.await(5,TimeUnit.SECONDS))
   posted.poll(500,TimeUnit.MILLISECONDS)?.invoke()
   assertEquals("newer",model.views.single().etag)
  }finally{release.countDown();model.close()}
 }

 @Test fun a_success_reply_without_a_games_array_keeps_the_last_valid_library(){
  val a=host(1)
  val body="""{"games":[{"id":"${"a".repeat(64)}","name":"A"}]}"""
  val calls=AtomicInteger()
  val posted=java.util.concurrent.LinkedBlockingQueue<()->Unit>()
  val store=listOf(a)
  val model=LibraryModel({store},{it()},{posted.add(it)},call={_,request->
   if(JSONObject(request).getString("path")!="/mygs/v1/library")null
   else if(calls.getAndIncrement()==0)reply(request,200,body,"valid")
   else reply(request,200,"""{"games":null}""","malformed")
  })
  try{
   model.refreshHost(a.id)
   repeat(2){checkNotNull(posted.poll(5,TimeUnit.SECONDS)).invoke()}
   assertEquals("A",model.titles.single().name)
   model.refreshHost(a.id)
   checkNotNull(posted.poll(5,TimeUnit.SECONDS)).invoke()
   assertEquals(listOf("A"),model.titles.map{it.name})
   assertEquals("valid",model.views.single().etag)
  }finally{model.close()}
 }

 @Test fun a_relocation_queued_before_pause_cannot_move_the_host(){
  val a=host(1)
  val posted=java.util.concurrent.LinkedBlockingQueue<()->Unit>()
  val store=listOf(a)
  val model=LibraryModel({store},{it()},{posted.add(it)},call={_,request->
   when(JSONObject(request).getString("path")){
    "/mygs/v1/library"->reply(request,200,"""{"games":[]}""")
    "/mygs/v1/jobs"->reply(request,200,"""{"jobs":[]}""")
    else->null
   }
  },locateCall={_,_,_,_->"""{"ok":true,"address":"10.0.0.9:48189"}"""})
  try{
   model.resume()
   repeat(3){checkNotNull(posted.poll(5,TimeUnit.SECONDS)).invoke()}
   model.networkChanged()
   val relocation=checkNotNull(posted.poll(5,TimeUnit.SECONDS))
   model.pause()
   relocation()
   assertEquals(a.address,store.single().address)
   assertEquals(a.address,model.views.single().host.address)
  }finally{model.close()}
 }

 @Test fun a_poll_that_changes_nothing_redraws_nothing(){
  val a=host(1)
  val body="""{"games":[{"id":"${"a".repeat(64)}","name":"A","installed":true,"launch_ready":true,"source":"steam"}]}"""
  val jobs=java.util.concurrent.atomic.AtomicReference("""{"jobs":[]}""")
  val store=listOf(a)
  val main=java.util.concurrent.Executors.newSingleThreadExecutor();val ran=AtomicInteger()
  val model=LibraryModel({store},{it()},{b->main.execute{b();ran.incrementAndGet()}},call={_,request->
   val r=JSONObject(request)
   when(r.getString("path")){
    "/mygs/v1/library"->if(r.isNull("if_none_match"))reply(request,200,body,"e1") else reply(request,304,"")
    "/mygs/v1/jobs"->reply(request,200,jobs.get())
    else->null
   }
  })
  // One poll posts three blocks: its library answer, the contact, its jobs answer.
  fun poll(){val before=ran.get();model.refreshHost(a.id);assertTrue(waitFor(5000){ran.get()>=before+3})}
  try {
   poll()
   assertEquals("e1",model.views.single().etag)
   val (views,titles)=model.views to model.titles
   val contact=model.lastContact[a.id]
   assertNotNull(contact)
   Thread.sleep(5)
   // A 304 and the same jobs: the views and titles stay the same instances; only the contact time moves.
   poll()
   assertSame(views,model.views);assertSame(titles,model.titles)
   assertTrue(model.lastContact[a.id]!!>contact!!)
   // A job that starts changes the view, not the titles.
   jobs.set("""{"jobs":[{"id":"j1","kind":"install","phase":{"state":"running"}}]}""")
   poll()
   assertNotSame(views,model.views);assertSame(titles,model.titles)
   assertEquals(1,model.jobs(a.id).size)
  }finally{model.close();main.shutdown()}
 }

 @Test fun a_full_answer_with_the_same_body_redraws_nothing_and_writes_no_snapshot(){
  val a=host(1)
  val body="""{"games":[{"id":"${"a".repeat(64)}","name":"A","installed":true,"launch_ready":true,"source":"steam"}]}"""
  val file=java.io.File(java.nio.file.Files.createTempDirectory("library").toFile(),"library.json")
  val store=listOf(a)
  val main=java.util.concurrent.Executors.newSingleThreadExecutor();val ran=AtomicInteger()
  // A host before body ETags: every answer is a 200 with an empty tag.
  val model=LibraryModel({store},{it()},{b->main.execute{b();ran.incrementAndGet()}},LibrarySnapshot(file),call={_,request->
   when(JSONObject(request).getString("path")){
    "/mygs/v1/library"->reply(request,200,body,"")
    "/mygs/v1/jobs"->reply(request,200,"""{"jobs":[]}""")
    else->null
   }
  })
  fun poll(){val before=ran.get();model.refreshHost(a.id);assertTrue(waitFor(5000){ran.get()>=before+3})}
  try {
   poll()
   assertTrue(file.delete())
   val (views,titles)=model.views to model.titles
   poll()
   assertSame(views,model.views);assertSame(titles,model.titles)
   assertFalse("an unchanged body rewrote the kept library",file.exists())
  }finally{model.close();main.shutdown()}
 }

 @Test fun a_job_that_finishes_reloads_its_hosts_library_at_once_and_is_told_once(){
  val a=host(1)
  val libraries=AtomicInteger();val jobReads=AtomicInteger()
  val (model,_)=model(a){_,request->
   when(JSONObject(request).getString("path")){
    "/mygs/v1/library"->{libraries.incrementAndGet();reply(request,200,"""{"games":[{"id":"${"a".repeat(64)}","source":"steam","source_id":"620","store":"steam","installed":true}]}""")}
    "/mygs/v1/jobs"->{
     val state=if(jobReads.incrementAndGet()==1)"running" else "completed"
     reply(request,200,"""{"jobs":[{"id":"u1","kind":"uninstall","store":"steam","game_id":"steam:620","category":"game","title":" Portal ","phase":{"state":"$state"}}]}""")
    }
    else->null
   }
  }
  val told=java.util.concurrent.CopyOnWriteArrayList<String>()
  model.notify={_,_,text->told.add(text)}
  try{
   model.refreshHost(a.id)
   assertTrue(waitFor(5000){jobReads.get()==1})
   model.refreshHost(a.id)
   // The second jobs read sees the uninstall finish: the library is read again without waiting for the next poll.
   assertTrue("the library was not read again",waitFor(5000){libraries.get()>=3})
   assertTrue(waitFor(5000){told.isNotEmpty()})
   Thread.sleep(300)
   assertEquals(listOf("Portal uninstalled"),told.toList())
  }finally{model.close()}
 }

 @Test fun jobs_already_finished_at_the_first_read_stay_quiet_unless_asked_here(){
  val done=GameJob("uninstall","steam","steam:620","completed","","","",null,1.0,1,"u1",category="game",title="Portal")
  val finishes=JobFinishes()
  assertEquals(emptyList<GameJob>(),finishes.fresh("h",listOf(done)){false})
  val other=JobFinishes()
  assertEquals(listOf(done),other.fresh("h",listOf(done)){true})
  // Told once: the next read of the same finished job is not news.
  assertEquals(emptyList<GameJob>(),other.fresh("h",listOf(done)){true})
  val later=done.copy(id="u2")
  assertEquals(listOf(later),finishes.fresh("h",listOf(done,later)){false})
 }

 private val playingBody="""{"playing":[{"hostId":"h1","gameId":"g","device":"GamingPc","deviceId":"pc","yours":false,"state":"playing"}]}"""
 private fun nowPlayingModel(a:PairedHost,answer:(JSONObject,String)->FeatureResponse?):LibraryModel {
  val main=java.util.concurrent.Executors.newSingleThreadExecutor()
  val body="""{"games":[{"id":"${"a".repeat(64)}","name":"A","installed":true,"launch_ready":true,"source":"steam"}]}"""
  return LibraryModel({listOf(a)},{it()},{main.execute(it)},call={_,request->
   val r=JSONObject(request)
   when(r.getString("path")){
    "/mygs/v1/library"->reply(request,200,body,"e1")
    "/mygs/v1/jobs"->reply(request,200,"""{"jobs":[]}""")
    LibraryModel.NOW_PLAYING->answer(r,request)
    else->null
   }
  })
 }

 @Test fun a_host_that_stops_answering_drops_the_now_playing_table(){
  val answering=java.util.concurrent.atomic.AtomicBoolean(true)
  val model=nowPlayingModel(host(1)){r,request->
   if(!answering.get())null
   else if(r.isNull("if_none_match"))reply(request,200,playingBody,"np-1") else {Thread.sleep(50);reply(request,304,"")}
  }
  try {
   model.resume()
   assertTrue(waitFor(5000){model.nowPlaying?.size==1})
   // The host goes away: what it said last is no longer shown as playing.
   answering.set(false)
   assertTrue(waitFor(5000){model.nowPlaying==null})
  }finally{model.close()}
 }

 @Test fun waking_asks_again_at_once_on_a_fresh_request(){
  val asked=java.util.concurrent.LinkedBlockingQueue<Boolean>()
  val model=nowPlayingModel(host(1)){r,request->
   asked.add(r.isNull("if_none_match"))
   // The first answer, then a long poll that hangs (a connection the host restart left dead).
   if(r.isNull("if_none_match")&&asked.size==1)reply(request,200,playingBody,"np-1") else {Thread.sleep(30_000);null}
  }
  try {
   model.resume()
   assertTrue(waitFor(5000){model.nowPlaying?.size==1})
   assertEquals(true,asked.poll(5,TimeUnit.SECONDS));assertEquals(false,asked.poll(5,TimeUnit.SECONDS))
   model.wake()
   assertEquals("a fresh request, not the hung long poll",true,asked.poll(2,TimeUnit.SECONDS))
  }finally{model.close()}
 }
 @Test fun waking_reads_the_library_again_while_an_old_read_still_hangs(){
  val reads=java.util.concurrent.atomic.AtomicInteger();val hang=java.util.concurrent.CountDownLatch(1)
  val (model,_)=model(host(1)){_,request->
   if(JSONObject(request).getString("path")!="/mygs/v1/library")null
   else if(reads.incrementAndGet()==1){hang.await(20,TimeUnit.SECONDS);null} else reply(request,200,"""{"games":[]}""")
  }
  try{
   model.resume();assertTrue(waitFor(5000){reads.get()==1})
   model.wake()
   assertTrue("at once, not at the next round",waitFor(3000){reads.get()>=2&&model.views.single().status==HostStatus.ONLINE})
  }finally{hang.countDown();model.close()}
 }
 private fun games(vararg names:String)="""{"games":[${names.mapIndexed{i,n->"""{"id":"${"$i".repeat(64)}","name":"$n"}"""}.joinToString(",")}]}"""
 private val DOWNLOAD="""{"jobs":[{"id":"j1","kind":"download","category":"downloads","phase":{"state":"running"}}]}"""

 @Test fun a_download_is_followed_by_its_jobs_and_the_library_read_only_when_one_changes_state(){
  val reads=ConcurrentHashMap<String,AtomicInteger>();val state=java.util.concurrent.atomic.AtomicReference("running")
  val (busy,idle)=host(1) to host(2)
  fun asked(h:PairedHost,path:String)=reads["${h.id}$path"]?.get()?:0
  val (model,_)=model(busy,idle){h,request->
   val path=JSONObject(request).getString("path");reads.getOrPut("${h.id}$path"){AtomicInteger()}.incrementAndGet()
   when{
    path=="/mygs/v1/library"->reply(request,200,games(),"e1")
    path=="/mygs/v1/jobs"&&h.id==idle.id->reply(request,200,"""{"jobs":[]}""")
    path=="/mygs/v1/jobs"->reply(request,200,"""{"jobs":[{"id":"j1","kind":"download","category":"downloads","phase":{"state":"${state.get()}"},"progress":{"fraction":0.${asked(h,path)}}}]}""")
    else->null
   }
  }
  fun job()=model.views.first{it.host.id==busy.id}.jobs.singleOrNull()
  try{
   model.resume()
   // Two fast rounds: the percent moves on, the library is not asked for again, nor anything of the other host.
   assertTrue(waitFor(LibraryModel.ACTIVE_POLL_MS*2+3000){asked(busy,"/mygs/v1/jobs")>=3&&job()?.fraction==0.3f})
   assertEquals(1,asked(busy,"/mygs/v1/library"));assertEquals(1,asked(idle,"/mygs/v1/library"));assertEquals(1,asked(idle,"/mygs/v1/jobs"))
   state.set("paused_by_user")
   assertTrue(waitFor(LibraryModel.ACTIVE_POLL_MS+3000){asked(busy,"/mygs/v1/library")==2&&job()?.state=="paused_by_user"})
  }finally{model.close()}
 }

 @Test fun a_round_of_a_download_does_not_lose_a_library_still_on_its_way(){
  val reads=AtomicInteger();val hang=CountDownLatch(1)
  val (model,_)=model(host(1)){_,request->
   when(JSONObject(request).getString("path")){
    "/mygs/v1/library"->when(reads.incrementAndGet()){
     1->reply(request,200,games("Old"),"e1")
     2->{hang.await(20,TimeUnit.SECONDS);reply(request,200,games("New"),"e2")}
     else->reply(request,200,games("New"),"e2")
    }
    "/mygs/v1/jobs"->reply(request,200,DOWNLOAD)
    else->null
   }
  }
  try{
   model.resume();assertTrue(waitFor(5000){model.titles.singleOrNull()?.name=="Old"&&model.views.single().jobs.isNotEmpty()})
   // Asked for after Close game or a finished job; the slow answer is overtaken by the next round.
   model.refreshHost(host(1).id)
   assertTrue(waitFor(LibraryModel.ACTIVE_POLL_MS+3000){model.titles.single().name=="New"})
  }finally{hang.countDown();model.close()}
 }

 @Test fun coming_back_at_once_reads_the_library_at_once(){
  val reads=AtomicInteger()
  val (model,_)=model(host(1)){_,request->
   if(JSONObject(request).getString("path")=="/mygs/v1/library")reply(request,200,games(if(reads.incrementAndGet()==1)"Old" else "New"),"e${reads.get()}") else null
  }
  try{
   model.resume();assertTrue(waitFor(5000){model.titles.singleOrNull()?.name=="Old"})
   model.pause();model.resume()
   assertTrue(waitFor(2500){model.titles.single().name=="New"})
  }finally{model.close()}
 }
}
