package app.mygs.core.settings

import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.receiver.FeatureResponse
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

private fun reply(status:Int,body:String)=FeatureResponse.decode(
 ("""{"request_id":1,"status":$status,"length":${body.toByteArray().size},"content_type":"application/json","etag":null}"""+"\n"+body).toByteArray(),1)

/** a game's own values live on the host the copy is on; "game_settings" is their cache. */
class HostGameValuesTest {
 private val copy=Game("a","1".repeat(64),"Portal 2","name:portal 2",true,true,false,"steam",false,"620")
 private val portal=Title("a:x","Portal 2",listOf(copy))
 private val path="/mygs/v1/games/${copy.id}/device-values"

 /** The host's store for this device and game, as `PUT` and `GET` keep it; [down] answers nothing. */
 private class FakeHost {
  val values=JSONObject();var down=false;var refuse=false
  val calls=mutableListOf<String>()
  fun call(hostId:String,method:String,path:String,body:JSONObject?):FeatureResponse?{
   calls+="$method $path";if(down)return null
   if(refuse)return reply(400,"""{"code":"invalid-value"}""")
   if(method=="PUT"){val v=body!!.getJSONObject("values");v.keys().forEach{k->if(v.isNull(k))values.remove(k) else values.put(k,v.get(k))}}
   return reply(200,JSONObject().put("values",values).toString())
  }
 }
 private class Setup(val store:FakePrefs=FakePrefs(),val defaults:FakePrefs=FakePrefs(),val host:FakeHost=FakeHost()){
  val games=GameStreamSettings(store,defaults)
  val values=HostGameValues(games,host::call,{it()},{120})
 }

 @Test fun each_value_maps_to_the_registry_and_back(){
  // Every pref key a game keeps has a registry key.
  assertEquals(GameStreamSettings.KEYS,HostGameValues.REGISTRY.keys)
  val cases=listOf(
   Triple("resolution",0,"current"),Triple("resolution",1080,"1920x1080"),Triple("resolution",480,"854x480"),Triple("resolution","2560x1080","2560x1080"),
   Triple("fps",120,120),Triple("hdr",false,false),Triple("picture_fit","fill","fill"),Triple("fec","off","off"),
   Triple("bitrate_mbps",0,0),Triple("max_bitrate_mbps",50,50),Triple("deadzone",10,10),
   Triple("stats_position","bottom_left","bottom_left"),Triple("audio_frame","10","10"),
  )
  for((pref,local,registry) in cases){
   assertEquals(pref,registry,HostGameValues.toRegistry(pref,local,120))
   assertEquals(pref,local,HostGameValues.fromRegistry(pref,registry))
  }
  // Frame rate 0 is unset, Display refresh the rate it resolves to here; an older build's FEC switch is its choice.
  assertNull(HostGameValues.toRegistry("fps",0,120))
  assertEquals(90,HostGameValues.toRegistry("fps",ClientSettings.DISPLAY_REFRESH,90))
  assertEquals("on",HostGameValues.toRegistry("fec",true,60))
  // A value of the wrong kind is no value.
  assertNull(HostGameValues.fromRegistry("hdr","yes"));assertNull(HostGameValues.fromRegistry("fps","60"));assertNull(HostGameValues.fromRegistry("codec",JSONObject.NULL))
 }

 @Test fun a_refresh_fills_the_cache_from_the_host(){
  val s=Setup()
  s.host.values.put("streaming.video_codec","hevc").put("display.resolution","1280x720").put("input.deadzone",15)
  assertTrue(s.values.refreshNow(portal,copy))
  val g=s.games.forGame(portal)
  assertEquals("hevc",g.codec);assertEquals(720,g.resolution);assertEquals(15,g.deadzone)
  assertEquals(1,s.values.version)
  // A value the host no longer keeps goes from the cache too.
  s.host.values.remove("input.deadzone")
  assertTrue(s.values.refreshNow(portal,copy))
  assertEquals(5,s.games.forGame(portal).deadzone);assertFalse(s.games.custom(portal,"app:deadzone"))
 }

 @Test fun a_value_that_appears_on_the_host_after_a_refresh_fills_the_cache_at_the_next(){
  val s=Setup()
  assertTrue(s.values.refreshNow(portal,copy))
  assertFalse(s.games.custom(portal))
  // The host keeps a value this device did not send (from another client).
  s.host.values.put("streaming.video_codec","av1")
  assertTrue(s.values.refreshNow(portal,copy))
  assertEquals("av1",s.games.forGame(portal).codec)
  assertTrue(s.games.custom(portal,"streaming:codec"))
 }

 @Test fun a_host_that_does_not_answer_leaves_the_cache(){
  val s=Setup();s.values.refreshNow(portal,copy)
  s.games.forGame(portal).changeCodec("av1")
  s.host.down=true
  assertFalse(s.values.refreshNow(portal,copy))
  assertEquals("av1",s.games.forGame(portal).codec)
 }

 @Test fun a_change_through_a_copys_view_is_written_to_its_host(){
  val s=Setup();s.values.refreshNow(portal,copy)
  s.games.forGame(portal,copy).apply{changeCodec("av1");changeMicrophone(true);changeFps(ClientSettings.DISPLAY_REFRESH)}
  assertEquals("av1",s.host.values.get("streaming.video_codec"));assertEquals(true,s.host.values.get("streaming.microphone"))
  assertEquals(120,s.host.values.get("display.fps"))
  // A view without a copy, and a default, are not sent.
  s.games.forGame(portal).changeLatency("quality");s.games.forGame(portal,copy).changeSounds(false)
  assertFalse(s.host.values.has("streaming.latency"))
  // Reset sends null: back to the general setting.
  s.values.reset(portal,copy,"streaming:codec")
  assertFalse(s.host.values.has("streaming.video_codec"));assertTrue(s.host.values.has("streaming.microphone"))
  s.values.reset(portal,copy)
  assertEquals(0,s.host.values.length());assertFalse(s.games.custom(portal))
 }

 @Test fun a_refused_write_keeps_the_value_and_sends_it_again_at_the_next_refresh(){
  val s=Setup();s.values.refreshNow(portal,copy)
  s.host.refuse=true
  s.games.forGame(portal,copy).changeCodec("av1")
  assertEquals("av1",s.games.forGame(portal).codec)
  s.host.refuse=false
  assertTrue(s.values.refreshNow(portal,copy))
  assertEquals("av1",s.host.values.get("streaming.video_codec"));assertEquals("av1",s.games.forGame(portal).codec)
 }

 /** The old format: values a build from before this change kept for a game on this phone only, `<game key>#<pref key>`. */
 @Test fun the_phones_old_values_move_to_the_host_once(){
  val store=FakePrefs()
  store.edit().putInt("steam:620#resolution",1080).putString("steam:620#codec","hevc").putBoolean("steam:620#hdr",false)
   .putInt("steam:620#fps",ClientSettings.DISPLAY_REFRESH).putBoolean("steam:620#fec",false).apply()
  val s=Setup(store)
  // Not migrated: a host that does not answer leaves them, and so does one that refuses them.
  s.host.down=true;assertFalse(s.values.refreshNow(portal,copy))
  s.host.down=false;s.host.refuse=true;assertFalse(s.values.refreshNow(portal,copy))
  assertEquals(1080,store.map["steam:620#resolution"]);assertEquals("hevc",s.games.forGame(portal).codec)
  s.host.refuse=false
  assertTrue(s.values.refreshNow(portal,copy))
  assertEquals("1920x1080",s.host.values.get("display.resolution"));assertEquals("hevc",s.host.values.get("streaming.video_codec"))
  assertEquals(false,s.host.values.get("display.hdr"));assertEquals(120,s.host.values.get("display.fps"));assertEquals("off",s.host.values.get("streaming.fec"))
  // The cache keeps the values, now read from the host.
  val g=s.games.forGame(portal)
  assertEquals(1080,g.resolution);assertEquals("hevc",g.codec);assertFalse(g.hdr);assertEquals(120,g.fps);assertEquals("off",g.fecMode)
  assertEquals(1080,store.map["steam:620#resolution"])
  // Once migrated: no second send, and the host's values win.
  s.host.calls.clear();s.host.values.put("streaming.video_codec","h264")
  assertTrue(s.values.refreshNow(portal,copy))
  assertEquals(listOf("GET $path"),s.host.calls);assertEquals("h264",s.games.forGame(portal).codec)
  // Another host's copy of the same game is migrated on its own.
  val other=copy.copy(hostId="b")
  s.host.calls.clear();assertTrue(s.values.refreshNow(portal,other))
  assertEquals("PUT $path",s.host.calls.first())
 }
 @Test fun a_reset_the_host_did_not_hear_is_sent_again(){
  for(row in listOf("streaming:codec",null)){
   val s=Setup();s.values.refreshNow(portal,copy)
   s.games.forGame(portal,copy).changeCodec("av1")
   s.host.down=true;s.values.reset(portal,copy,row)
   assertFalse(s.values.refreshNow(portal,copy));assertFalse(s.games.custom(portal))
   // Also after the app was closed meanwhile.
   s.host.down=false;val again=HostGameValues(s.games,s.host::call,{it()},{120})
   assertTrue(again.refreshNow(portal,copy))
   assertFalse("$row",s.host.values.has("streaming.video_codec"));assertFalse(s.games.custom(portal))
   // Once: another device's later value stands.
   s.host.values.put("streaming.video_codec","hevc");s.host.calls.clear()
   assertTrue(again.refreshNow(portal,copy));assertEquals(listOf("GET $path"),s.host.calls);assertEquals("hevc",s.games.forGame(portal).codec)
  }
 }

 @Test fun a_change_made_while_the_host_is_read_is_not_written_over(){
  val store=FakePrefs();val games=GameStreamSettings(store,FakePrefs());val host=FakeHost();val waiting=ArrayDeque<()->Unit>()
  var during={}
  val values=HostGameValues(games,{h,m,p,b->host.call(h,m,p,b).also{if(m=="GET")during()}},{waiting.addLast(it)},{120})
  values.refreshNow(portal,copy)
  during={during={};games.forGame(portal,copy).changeCodec("av1")}
  values.refreshNow(portal,copy)
  assertEquals("the answer is older than the change","av1",games.forGame(portal).codec)
  // Play right after a change whose request is still queued: the refresh before the launch sends it itself.
  games.forGame(portal,copy).changeLatency("quality")
  assertTrue(values.refreshNow(portal,copy))
  assertEquals("quality",games.forGame(portal).latency);assertEquals("quality",host.values.get("streaming.latency"));assertEquals("av1",host.values.get("streaming.video_codec"))
  while(waiting.isNotEmpty())waiting.removeFirst()()
  assertEquals("quality",host.values.get("streaming.latency"))
 }

 @Test fun quick_changes_leave_the_last_one_on_the_host(){
  val games=GameStreamSettings(FakePrefs(),FakePrefs());val host=FakeHost();val waiting=ArrayDeque<()->Unit>()
  HostGameValues(games,host::call,{waiting.addLast(it)},{120})
  val g=games.forGame(portal,copy);g.changeCodec("av1");g.changeCodec("hevc")
  // The pool may run them in any order.
  waiting.removeLast()();waiting.removeFirst()()
  assertEquals("hevc",host.values.get("streaming.video_codec"))
 }
 @Test fun a_change_for_one_hosts_copy_survives_a_look_at_another_hosts(){
  val here=copy.copy(hostId="b");val a=FakeHost();val b=FakeHost();val games=GameStreamSettings(FakePrefs(),FakePrefs())
  val values=HostGameValues(games,{h,m,p,body->(if(h=="b")b else a).call(h,m,p,body)},{it()},{120})
  values.refreshNow(portal,copy);values.refreshNow(portal,here)
  b.down=true;games.forGame(portal,here).changeCodec("av1")
  // The other copy's page fills the title's one cache with that host's values.
  assertTrue(values.refreshNow(portal,copy));assertNotEquals("av1",games.forGame(portal).codec)
  b.down=false;assertTrue(values.refreshNow(portal,here))
  assertEquals("av1",b.values.get("streaming.video_codec"));assertEquals("av1",games.forGame(portal).codec);assertFalse(a.values.has("streaming.video_codec"))
 }

 @Test fun changes_waiting_for_a_slow_host_go_out_together(){
  val games=GameStreamSettings(FakePrefs(),FakePrefs());val host=FakeHost();val waiting=ArrayDeque<()->Unit>()
  HostGameValues(games,host::call,{waiting.addLast(it)},{120})
  val g=games.forGame(portal,copy);for(v in 1..5)g.changeDeadzone(v*5);g.changeCodec("av1")
  while(waiting.isNotEmpty())waiting.removeFirst()()
  assertEquals(1,host.calls.size);assertEquals(25,host.values.get("input.deadzone"));assertEquals("av1",host.values.get("streaming.video_codec"))
 }

 @Test fun a_reset_the_host_refuses_does_not_keep_its_values_unread(){
  val games=GameStreamSettings(FakePrefs(),FakePrefs());val host=FakeHost()
  // An older host refuses a whole write for one value it does not know.
  val values=HostGameValues(games,{h,m,p,b->if(m=="PUT"&&b!!.getJSONObject("values").isNull("streaming.chroma")&&b.getJSONObject("values").has("streaming.chroma"))reply(400,"""{"code":"invalid-value"}""") else host.call(h,m,p,b)},{it()},{120})
  values.refreshNow(portal,copy)
  games.forGame(portal,copy).changeCodec("av1");values.reset(portal,copy)
  host.values.put("streaming.latency","quality")
  assertTrue(values.refreshNow(portal,copy));assertEquals("quality",games.forGame(portal).latency)
 }
 @Test fun one_refused_value_does_not_hold_up_the_others(){
  val games=GameStreamSettings(FakePrefs(),FakePrefs());val host=FakeHost();var busy=false
  // An older host that does not know Chroma, whatever is asked of it.
  val values=HostGameValues(games,{h,m,p,b->when{busy&&m=="PUT"->reply(503,"{}");m=="PUT"&&b!!.getJSONObject("values").has("streaming.chroma")->reply(400,"""{"code":"invalid-value"}""");else->host.call(h,m,p,b)}},{it()},{120})
  host.values.put("streaming.video_codec","hevc");values.refreshNow(portal,copy)
  games.forGame(portal,copy).changeChroma("444")
  values.reset(portal,copy,"streaming:codec");assertFalse("the reset landed",host.values.has("streaming.video_codec"))
  games.forGame(portal,copy).changeLatency("quality");assertEquals("quality",host.values.get("streaming.latency"))
  assertTrue(values.refreshNow(portal,copy));assertEquals("kept here","444",games.forGame(portal).chroma)
  // Busy is no refusal: a reset waits for it.
  busy=true;values.reset(portal,copy,"streaming:latency");assertFalse(values.refreshNow(portal,copy))
  busy=false;assertTrue(values.refreshNow(portal,copy));assertFalse(host.values.has("streaming.latency"))
 }

 @Test fun changes_queued_for_a_host_that_is_away_ask_it_once(){
  val s=Setup();val waiting=ArrayDeque<()->Unit>();val values=HostGameValues(s.games,s.host::call,{waiting.addLast(it)},{120})
  s.host.down=true;for(v in 1..10)s.games.forGame(portal,copy).changeDeadzone(v)
  while(waiting.isNotEmpty())waiting.removeFirst()()
  assertEquals(1,s.host.calls.size)
  s.host.down=false;assertTrue(values.refreshNow(portal,copy));assertEquals(10,s.host.values.get("input.deadzone"))
 }
 @Test fun changes_made_while_a_host_does_not_answer_hold_one_worker(){
  val games=GameStreamSettings(FakePrefs(),FakePrefs());val host=FakeHost();val hang=java.util.concurrent.CountDownLatch(1);val asked=java.util.concurrent.atomic.AtomicInteger()
  val pool=java.util.concurrent.Executors.newFixedThreadPool(3)
  try{
   HostGameValues(games,{h,m,p,b->asked.incrementAndGet();hang.await(20,java.util.concurrent.TimeUnit.SECONDS);synchronized(host){host.call(h,m,p,b)}},{pool.execute(it)},{120})
   games.forGame(portal,copy).changeDeadzone(0)
   val end=System.nanoTime()+5_000_000_000;while(asked.get()==0&&System.nanoTime()<end)Thread.sleep(5)
   // One after the other, as a person steps a row while the first request hangs.
   for(v in 10..30 step 5){games.forGame(portal,copy).changeDeadzone(v);Thread.sleep(20)}
   val other=java.util.concurrent.CountDownLatch(1);pool.execute{other.countDown()}
   assertTrue("an install or a refresh of another host goes on",other.await(3,java.util.concurrent.TimeUnit.SECONDS));assertEquals(1,asked.get())
   hang.countDown()
   val done=System.nanoTime()+5_000_000_000;while(synchronized(host){host.values.opt("input.deadzone")}!=30&&System.nanoTime()<done)Thread.sleep(5)
   assertEquals(30,synchronized(host){host.values.opt("input.deadzone")});assertEquals("the rest went together",2,asked.get())
  }finally{hang.countDown();pool.shutdownNow()}
 }

 @Test fun a_copy_on_a_host_that_knows_less_still_gets_the_rest_the_first_time(){
  val store=FakePrefs();store.edit().putString("steam:620#codec","hevc").putString("steam:620#chroma","444").apply()
  val games=GameStreamSettings(store,FakePrefs());val host=FakeHost();host.values.put("streaming.latency","quality")
  val values=HostGameValues(games,{h,m,p,b->if(m=="PUT"&&b!!.getJSONObject("values").has("streaming.chroma"))reply(400,"""{"code":"invalid-value"}""") else host.call(h,m,p,b)},{it()},{120})
  assertTrue(values.refreshNow(portal,copy))
  assertEquals("hevc",host.values.get("streaming.video_codec"))
  val g=games.forGame(portal);assertEquals("quality",g.latency);assertEquals("hevc",g.codec);assertEquals("kept here","444",g.chroma)
 }
 @Test fun a_first_refresh_that_failed_does_not_bring_an_old_value_back(){
  val there=copy.copy(hostId="b");val a=FakeHost();val b=FakeHost();val games=GameStreamSettings(FakePrefs(),FakePrefs())
  val values=HostGameValues(games,{h,m,p,body->(if(h=="b")b else a).call(h,m,p,body)},{it()},{120})
  a.values.put("streaming.video_codec","hevc");values.refreshNow(portal,copy)
  b.down=true;assertFalse(values.refreshNow(portal,there))
  // Changed, then reset, through the other copy meanwhile.
  games.forGame(portal,copy).changeCodec("av1")
  b.down=false;assertTrue(values.refreshNow(portal,there));assertEquals("av1",b.values.get("streaming.video_codec"));assertEquals("av1",games.forGame(portal).codec)
  // What was changed for that copy itself stays owed through a failure.
  val new=copy.copy(hostId="c");val c=FakeHost().apply{down=true};val more=HostGameValues(games,{h,m,p,body->(if(h=="c")c else a).call(h,m,p,body)},{it()},{120})
  games.forGame(portal,new).changeLatency("quality");assertFalse(more.refreshNow(portal,new))
  more.refreshNow(portal,copy);c.down=false;assertTrue(more.refreshNow(portal,new));assertEquals("quality",c.values.get("streaming.latency"))
 }
}
