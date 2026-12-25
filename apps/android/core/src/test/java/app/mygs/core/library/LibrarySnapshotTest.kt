package app.mygs.core.library

import app.mygs.core.hosts.PairedHost
import app.mygs.core.launch.await
import app.mygs.core.settings.FakePrefs
import app.mygs.receiver.FeatureResponse
import kotlinx.coroutines.launch
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.nio.file.Files
import app.mygs.core.launch.LaunchLink
import app.mygs.core.launch.LinkTarget

class LibrarySnapshotTest {
 private fun file()=File(Files.createTempDirectory("library").toFile(),"library.json")
 private fun body(name:String,running:Boolean=false,playedOnHost:Boolean=false)="""{"games":[{"id":"${"a".repeat(64)}","name":"$name","installed":true,"launch_ready":true,"running":$running,"local_running":$playedOnHost,"source":"steam"}],"pc_busy":true}"""
 private fun reply(request:String,status:Int,body:String):FeatureResponse {
  val id=JSONObject(request).getLong("request_id");val bytes=body.toByteArray()
  return FeatureResponse.decode("${JSONObject().put("request_id",id).put("status",status).put("content_type","application/json").put("length",bytes.size)}\n".toByteArray()+bytes,id)
 }
 private fun host(n:Int)=byteArrayOf(n.toByte()).let{PairedHost(it.joinToString(""){b->"%02x".format(b)}.padEnd(64,'0'),"Host $n","10.0.0.$n:48189",it)}

 @Test fun what_a_host_sent_is_read_back_by_the_next_run(){
  val file=file()
  LibrarySnapshot(file).apply{put("one",body("A"),"e1");put("two",body("B"),null)}
  assertEquals(mapOf("one" to KeptLibrary(body("A"),"e1"),"two" to KeptLibrary(body("B"),null)),LibrarySnapshot(file).read())
  // A host no longer paired leaves.
  LibrarySnapshot(file).keep(setOf("two"))
  assertEquals(setOf("two"),LibrarySnapshot(file).read().keys)
  assertFalse(File(file.path+".tmp").exists())
 }

 @Test fun a_damaged_or_other_version_file_reads_as_nothing_kept(){
  val file=file()
  assertTrue(LibrarySnapshot(file).read().isEmpty())
  file.writeText("{\"version\":1,\"hosts\":{\"one\":");assertTrue(LibrarySnapshot(file).read().isEmpty())
  file.writeText("""{"version":3,"hosts":{"one":"x"}}""");assertTrue(LibrarySnapshot(file).read().isEmpty())
  // It is replaced by the next answer.
  LibrarySnapshot(file).put("one",body("A"),"e1")
  assertEquals(KeptLibrary(body("A"),"e1"),LibrarySnapshot(file).read()["one"])
 }

 @Test fun a_version_1_file_reads_as_bodies_without_an_etag_and_is_written_as_version_2(){
  val file=file()
  val v1=JSONObject().put("version",1).put("hosts",JSONObject().put("one",body("A")).put("two",body("B")))
  file.writeText(v1.toString())
  assertEquals(mapOf("one" to KeptLibrary(body("A"),null),"two" to KeptLibrary(body("B"),null)),LibrarySnapshot(file).read())
  // The next answer writes version 2; the other host's body stays.
  LibrarySnapshot(file).put("one",body("A2"),"e2")
  assertEquals(2,JSONObject(file.readText()).getInt("version"))
  assertEquals(mapOf("one" to KeptLibrary(body("A2"),"e2"),"two" to KeptLibrary(body("B"),null)),LibrarySnapshot(file).read())
 }

 @Test fun kept_games_are_not_running_and_a_damaged_body_is_no_games(){
  val (a,b)=host(1) to host(2)
  val views=keptViews(listOf(a,b),mapOf(a.id to KeptLibrary(body("A",running=true),null),b.id to KeptLibrary("not json","e9")))
  assertEquals(listOf("A"),views[0].games.map{it.name})
  assertFalse(views[0].games.single().running)
  assertEquals(HostStatus.CHECKING,views[0].status)
  // No ETag: the host's first answer is its whole list, with what runs now.
  assertNull(views[0].etag);assertFalse(views[0].busy)
  assertTrue(views[1].games.isEmpty())
  // A damaged body keeps no ETag: the host's answer must be its whole list.
  assertNull(views[1].etag)
 }

 @Test fun kept_local_play_stays_hidden_until_the_host_confirms_it(){
  val a=host(1)
  val saved=KeptLibrary(body("Kept",playedOnHost=true),"e1")
  val confirmed=mutableListOf<Game>()
  val views=keptViews(listOf(a),mapOf(a.id to saved)){_,sent->confirmed+=sent.first}
  assertTrue(confirmed.single().playedOnHost)
  assertFalse(views.single().games.single().isPlaying)
 }

 @Test fun a_first_answer_of_304_confirms_the_kept_library_with_what_runs(){
  val a=host(1)
  val hosts=listOf(a)
  val file=file();LibrarySnapshot(file).put(a.id,body("Kept",running=true),"e1")
  val asked=mutableListOf<Any?>();val done=java.util.concurrent.CountDownLatch(1)
  val model=LibraryModel({hosts},{},{it()},LibrarySnapshot(file),call={_,request->
   val r=JSONObject(request)
   if(r.getString("path")=="/mygs/v1/library"){asked+=r.get("if_none_match");reply(request,304,"")}
   else{done.countDown();null}
  })
  // Kept: shown not running, with its ETag.
  assertFalse(model.views.single().games.single().running)
  assertEquals("e1",model.views.single().etag)
  model.refreshHost(a.id)
  assertTrue(done.await(5,java.util.concurrent.TimeUnit.SECONDS))
  assertEquals(listOf<Any?>("e1"),asked)
  val view=model.views.single()
  assertEquals(HostStatus.ONLINE,view.status)
  assertTrue(view.games.single().running);assertTrue(view.busy)
  assertTrue(model.titles.single().running)
  model.close()
 }

 @Test fun a_busy_answer_before_the_first_304_still_lets_it_confirm_what_runs(){
  val a=host(1)
  val hosts=listOf(a)
  val file=file();LibrarySnapshot(file).put(a.id,body("Kept",running=true),"e1")
  val answers=java.util.concurrent.LinkedBlockingQueue(listOf(429,304))
  val model=LibraryModel({hosts},{},{it()},LibrarySnapshot(file),call={_,request->
   if(JSONObject(request).getString("path")!="/mygs/v1/library")null
   else answers.poll()!!.let{reply(request,it,if(it==304)"" else """{"error":"busy"}""")}
  })
  model.refreshHost(a.id)
  assertTrue(waitFor{answers.size==1&&model.views.single().status==HostStatus.ONLINE})
  assertFalse(model.views.single().games.single().running)
  model.refreshHost(a.id)
  assertTrue(waitFor{model.views.single().games.single().running})
  assertTrue(model.views.single().busy)
  model.close()
 }
 private fun waitFor(done:()->Boolean):Boolean{val end=System.currentTimeMillis()+5000;while(System.currentTimeMillis()<end){if(done())return true;Thread.sleep(20)};return done()}

 @Test fun deferred_restore_publishes_the_kept_titles_and_etag()=kotlinx.coroutines.runBlocking<Unit>{
  val a=host(1)
  val hosts=listOf(a)
  val file=file();LibrarySnapshot(file).put(a.id,body("Kept",running=true),"e1")
  val model=LibraryModel({hosts},{},{it()},LibrarySnapshot(file),deferKept=true)
  try{
   assertEquals(a,model.host(a.id))
   assertTrue(model.titles.isEmpty())
   model.restoreKept()
   assertEquals("Kept",model.titles.single().name)
   assertFalse(model.titles.single().running)
   assertEquals("e1",model.views.single().etag)
  }finally{model.close()}
 }

 @Test fun deferred_hosts_are_loaded_with_the_snapshot()=kotlinx.coroutines.runBlocking<Unit>{
  val a=host(1)
  val hosts=listOf(a)
  val file=file();LibrarySnapshot(file).put(a.id,body("Kept"),"e1")
  val model=LibraryModel({hosts},{},{it()},LibrarySnapshot(file),deferKept=true,deferHosts=true)
  try{
   assertTrue(model.views.isEmpty())
   model.restoreKept()
   assertEquals(a,model.views.single().host)
   assertEquals("Kept",model.titles.single().name)
   assertEquals("e1",model.views.single().etag)
  }finally{model.close()}
 }

 @Test fun only_the_latest_queued_merge_publishes_titles()=kotlinx.coroutines.runBlocking<Unit>{
  val a=host(1)
  val hosts=mutableListOf(a)
  val file=file();LibrarySnapshot(file).put(a.id,body("Kept"),"e1")
  val model=LibraryModel({hosts},{},{it()},LibrarySnapshot(file),mergeScope=this)
  try{
   model.preview(listOf(model.views.single().let{it.copy(games=it.games.map{g->g.copy(running=true)})}))
   model.closed(a.id)
   assertTrue(model.titlesPending)
   hosts[0]=host(2)
   model.reload()
   assertEquals("Kept",model.titles.single().name)
   kotlinx.coroutines.withTimeout(5000){
    while(model.titlesPending)kotlinx.coroutines.delay(1)
   }
   assertTrue(model.titles.isEmpty())
  }finally{model.close()}
 }

 @Test fun the_library_is_there_at_start_before_any_host_is_asked(){
  val a=host(1)
  val hosts=listOf(a)
  val file=file();LibrarySnapshot(file).put(a.id,body("Kept"),null)
  val posted=mutableListOf<()->Unit>()
  // Nothing is run and no host is asked: `resume` was not called, the hosts may be slow or off.
  val model=LibraryModel({hosts},{},{posted+=it},LibrarySnapshot(file))
  assertEquals(listOf("Kept"),model.titles.map{it.name})
  assertTrue(posted.isEmpty())
  // The host is neither online nor known offline yet: its tiles carry no Offline tag.
  assertFalse(model.online(a.id));assertFalse(model.offline(a.id))
  model.close()
  // Without a kept library the same start has no titles.
  val empty=LibraryModel({hosts},{},{})
  assertTrue(empty.titles.isEmpty());empty.close()
 }
 /** A shortcut opened as the app starts: the host has answered, its games are still being sorted. */
 @Test fun a_link_waits_for_titles_still_being_sorted()=kotlinx.coroutines.runBlocking<Unit>{
  val a=host(1);val posted=java.util.concurrent.LinkedBlockingQueue<()->Unit>()
  val model=LibraryModel({listOf(a)},{},{posted.add(it)},null,call={_,request->
   if(JSONObject(request).getString("path")=="/mygs/v1/library")reply(request,200,body("New")) else null
  },mergeScope=this)
  try{
   model.refreshHost(a.id)
   while(!model.titlesPending)posted.poll(5,java.util.concurrent.TimeUnit.SECONDS)!!.invoke()
   assertTrue(model.titles.isEmpty())
   val game=model.views.single().games.single()
   // As the app's frame clock does; the answer must come from the sorted titles, not from the wait running out.
   val pump=launch{while(true){androidx.compose.runtime.snapshots.Snapshot.sendApplyNotifications();kotlinx.coroutines.delay(5)}}
   val target=kotlinx.coroutines.withTimeout(5000){model.await(LaunchLink.of(game),60_000)}
   pump.cancel()
   assertEquals("New",(target as LinkTarget.Play).game.name)
  }finally{model.close()}
 }
}
