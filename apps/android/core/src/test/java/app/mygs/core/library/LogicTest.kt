package app.mygs.core.library

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.emulator.*
import app.mygs.core.hosts.*
import app.mygs.core.pads.*
import app.mygs.core.panel.*
import app.mygs.core.settings.*
import app.mygs.core.stream.*
import app.mygs.receiver.PadBit
import app.mygs.receiver.PadState
import app.mygs.receiver.PadProfile
import app.mygs.receiver.PadDevice
import app.mygs.receiver.DecodeSupport

class LogicTest {
 private fun game(host:String,id:Char,name:String,key:String=name.lowercase(),ready:Boolean=true,running:Boolean=false,installed:Boolean=ready)=
  Game(host,id.toString().repeat(64),name,key,installed,ready,running,"steam",false)

 @Test fun the_same_title_on_two_hosts_is_one_tile_and_running_and_ready_come_first(){
  val a=PairedHost("a","Den","1.1.1.1:48200",byteArrayOf(1))
  val b=PairedHost("b","Deck","1.1.1.2:48200",byteArrayOf(2))
  val titles=mergeTitles(listOf(
   HostView(a,HostStatus.ONLINE,listOf(game("a",'1',"Zelda"),game("a",'2',"Astro",ready=false,installed=false))),
   HostView(b,HostStatus.ONLINE,listOf(game("b",'3',"Zelda"),game("b",'4',"Celeste",running=true))),
  ))
  assertEquals(listOf("Celeste","Zelda","Astro"),titles.map{it.name})
  assertEquals(2,titles[1].copies.size)
 }

 @Test fun play_prefers_a_running_copy_then_a_ready_copy_on_an_online_host(){
  val t=Title("x","X",listOf(game("a",'1',"X"),game("b",'2',"X")))
  assertEquals("b",t.best{it=="b"}.hostId)
  val running=Title("x","X",listOf(game("a",'1',"X"),game("b",'2',"X",running=true)))
  assertEquals("b",running.best{it=="a"}.hostId)
 }

 @Test fun the_library_reply_keeps_only_valid_games(){
  val id="a".repeat(64)
  val (games,busy)=parseLibrary("h","""{"games":[{"id":"$id","name":"Hades","title_key":"name:hades","installed":true,"launch_ready":true,"running":false,"source":"steam","source_id":"1145360","logo":true},{"id":"short","name":"Bad"}],"pc_busy":true}""")
  assertEquals(1,games.size);assertTrue(busy)
  assertEquals("1145360",games[0].sourceId);assertTrue(games[0].hasLogo&&games[0].ready)
 }

 @Test fun an_extension_badge_key_is_kept_only_when_16_lowercase_hex(){
  fun badge(k:String)=parseLibrary("h","{\"games\":[{\"id\":\"${"a".repeat(64)}\",\"extension\":\"astroport\"$k}]}").first[0]
  assertEquals("0123456789abcdef",badge(",\"extension_badge\":\"0123456789abcdef\"").extensionBadge)
  assertEquals("astroport",badge("").extension);assertEquals("",badge("").extensionBadge)
  assertEquals("",badge(",\"extension_badge\":\"0123456789ABCDEF\"").extensionBadge)
  assertEquals("",badge(",\"extension_badge\":\"abc\"").extensionBadge)
 }

 @Test fun host_controllers_read_as_one_line_each(){
  val pads=parseHostPads("""{"pads":[{"id":"7","name":"DualSense","family":"dualsense","connection":"bluetooth","battery":80},{"id":"8","name":"Xbox","connection":"usb","battery":null,"charging":true,"playing":"Hades"}]}""")
  assertEquals(listOf(80 to false,null to true),pads.map{it.battery to it.charging})
  assertEquals(listOf("Bluetooth · 80%","USB · Charging · Playing Hades"),pads.map{it.line})
 }

 /** A dark ground only holds the marks of different stores together. */
 @Test fun one_stores_mark_stands_alone_and_two_stores_share_a_ground(){
  fun g(host:String,id:Char,source:String)=Game(host,id.toString().repeat(64),"X","x",true,true,false,source,false)
  fun marks(vararg copies:Game)=coverMarks(Title("x","X",copies.toList()),copies.first())
  assertEquals(CoverMarks(listOf("steam"),"",false),marks(g("a",'1',"steam")))
  // The same store on two devices, or twice on one, is still one mark.
  assertEquals(CoverMarks(listOf("steam"),"",false),marks(g("a",'1',"steam"),g("b",'2',"steam")))
  assertEquals(CoverMarks(listOf("epicgames"),"",false),marks(g("a",'1',"epicgames"),g("a",'2',"epicgames")))
  assertEquals(CoverMarks(listOf("steam","gog"),"",true),marks(g("a",'1',"steam"),g("b",'2',"gog")))
  assertEquals(CoverMarks(listOf("steam","gog"),"+2",true),marks(g("a",'1',"steam"),g("b",'2',"gog"),g("b",'3',"steam"),g("b",'4',"epicgames")))
 }

 @Test fun covers_mark_titles_with_several_copies_as_the_desktop_does(){
  fun g(host:String,id:Char,source:String)=Game(host,id.toString().repeat(64),"GTA V","gta",true,true,false,source,false)
  assertEquals(null,titleMarker(Title("x","X",listOf(g("a",'1',"steam")))))
  assertEquals(Marker(listOf("epicgames"),"+1"),titleMarker(Title("x","X",listOf(g("a",'1',"epicgames"),g("a",'2',"epicgames")))))
  assertEquals(Marker(listOf("steam"),"2 hosts"),titleMarker(Title("x","X",listOf(g("a",'1',"steam"),g("b",'2',"steam")))))
  assertEquals(Marker(listOf("steam","epicgames"),"+1"),titleMarker(Title("x","X",listOf(g("a",'1',"steam"),g("a",'2',"epicgames"),g("b",'3',"steam")))))
  // A store's logo has its colour while one of its copies is installed.
  val mixed=Title("x","X",listOf(g("a",'1',"steam").copy(installed=false),g("b",'2',"steam"),g("a",'3',"epicgames").copy(installed=false)))
  assertTrue(mixed.installedFrom("steam"));assertFalse(mixed.installedFrom("epicgames"))
 }

 @Test fun jobCategoriesMatchDownloadsAndGameCopiesWithoutKindLists() {
  val game = Game("h", "a".repeat(64), "Hades", "hades", false, false, false, "epicgames", false, "Fish")
  val jobs = parseJobs("""{"jobs":[
   {"id":"download","category":"downloads","kind":"future-transfer","store":"epic","game_id":"Fish",
    "phase":{"state":"running"},"status":"Downloading","progress":{"done":25,"total":100},"updated":9,"order":2},
   {"id":"other-store","category":"downloads","kind":"download","store":"steam","game_id":"Fish",
    "phase":{"state":"running"},"updated":20},
   {"id":"build","category":"game","kind":"extension","store":"astroport","game_id":"adapter-id",
    "phase":{"state":"running"},"status":"Building game files","stage":{"index":1,"count":3,"word":"Relinking","unit":"files"},
    "extension":{"item":"build","label":"Build game files","game":"${game.id}"},"progress":{"fraction":0.3},"updated":10,"order":3},
   {"id":"other-copy","category":"game","kind":"extension","store":"epic","game_id":"Fish",
    "phase":{"state":"running"},"extension":{"game":"${"b".repeat(64)}"},"updated":21},
   {"id":"background","category":"background","kind":"download","store":"epic","game_id":"Fish",
    "phase":{"state":"running"},"extension":{"game":"${game.id}"},"updated":22}
  ]}""")

  assertEquals(listOf("download", "build"), jobs.filter { jobFor(game, listOf(it)) != null }.map { it.id })
  val download = jobs.first()
  val build = jobFor(game, jobs)!!
  assertEquals("build", build.id)
  val countedBuild = build.copy(category = "downloads")
  assertEquals(countedBuild, jobFor(game, listOf(countedBuild)))
  assertNull(jobFor(game.copy(id = "b".repeat(64)), listOf(countedBuild)))
  assertEquals("Build game files", build.displayTitle)
  assertEquals("build", build.extension?.item)
  assertEquals("files", build.stage?.unit)
  assertEquals(CoverStatus("Relinking", 30, Tone.RUNNING), coverStatus(build))
  assertEquals("Building game files", coverStatus(build.copy(stage = null)).label)
  assertEquals("Update required", coverStatus(build.copy(state = "failed", lastErrorCode = "update-required")).label)
  assertNull(build.lastErrorCode)
  assertEquals(CoverStatus("Downloading", 25, Tone.RUNNING), coverStatus(download))
  assertEquals(CoverStatus("Queued", null, Tone.QUEUED), coverStatus(download.copy(state = "queued", status = "")))
  assertEquals("Needs you", coverStatus(download.copy(state = "needs_owner", status = "")).label)
  assertEquals(download, jobFor(game, listOf(build.copy(state = "failed"), download)))
  assertNull(jobFor(game, listOf(build.copy(state = "completed"))))
  assertEquals(JobActions(null, true), coverJobActions(build))
  assertNull(jobActionRequest(build, "pause"))
  val cancel = jobActionRequest(build, "cancel")!!
  assertEquals("/mygs/v1/jobs/build/cancel", cancel.first)
  assertTrue(cancel.second.getBoolean("keepData"))
  val legacy = jobActionRequest(download, "pause")!!
  assertEquals("/mygs/v1/jobs/pause", legacy.first)
  assertEquals("download", legacy.second.getString("id"))
 }

 @Test fun a_reason_shows_only_in_words_for_an_installed_game(){
  assertEquals("",parseFacts(org.json.JSONObject("""{"launch_ready":false,"installed":false,"readiness_reason":"not-installed"}""")).reason)
  assertEquals("",parseFacts(org.json.JSONObject("""{"launch_ready":false,"installed":true,"readiness_reason":"runtime-missing"}""")).reason)
 }

 @Test fun a_missing_launcher_shows_its_word_and_its_question(){
  assertEquals("Launcher needed",parseFacts(JSONObject("""{"launch_ready":true,"installed":true,"readiness_reason":"launcher-required"}""")).reason)
  val error=JSONObject("""{"code":"launcher-required","category":"conflict","launcher":{"id":"ubisoft","name":"Ubisoft Connect","url":"https://github.com/o/r/tree/v1","own_copy":true}}""")
  assertEquals(LauncherNeeded("ubisoft","Ubisoft Connect","https://github.com/o/r/tree/v1",true),launcherNeeded(error))
  error.getJSONObject("launcher").put("own_copy",false)
  assertFalse(launcherNeeded(error)!!.ownCopy)
  error.getJSONObject("launcher").put("url","https://example.com/o/r")
  assertNull(launcherNeeded(error))
  error.getJSONObject("launcher").put("url","https://github.com/o/r").put("id","a".repeat(33))
  assertNull(launcherNeeded(error))
  assertNull(launcherNeeded(JSONObject("""{"code":"game-waiting"}""")))
  assertNull(launcherNeeded(null))
 }

 @Test fun the_facts_read_as_one_line_without_empty_parts(){
  assertEquals("Version 1.0  ·  2024  ·  Platform, Adventure  ·  3.8 GB",factsLine(GameFacts(version="1.0",year="2024",genres=listOf("Platform","Adventure"),size=4080218931)))
  assertEquals("",factsLine(GameFacts()))
 }

 @Test fun short_dotted_and_v_prefixed_versions_show_in_the_facts(){
  for(version in listOf("1.2","v2.0.3","1.0.0.12","v2","1.23456789012345")){
   assertEquals("Version $version",factsLine(GameFacts(version=version)))
  }
 }

 @Test fun build_ids_and_long_versions_leave_the_other_facts_intact(){
  for(version in listOf("26217002","2026_12_08","a0b1c2d3","version","1.234567890123456","v1234567890123456")){
   assertEquals("Deluxe  ·  2026",factsLine(GameFacts(edition="Deluxe",version=version,year="2026")))
  }
 }

 @Test fun a_library_entrys_capabilities_change_nothing(){
  val bare=JSONObject("""{"version":"1.0","installed":true}""")
  val flagged=JSONObject("""{"version":"1.0","installed":true,"capabilities":["settings","cheats","trophies"]}""")
  assertEquals(parseFacts(bare),parseFacts(flagged))
 }

 @Test fun picture_settings_become_stream_preferences(){
  val prefs=FakePrefs()
  val s=ClientSettings(prefs)
  assertEquals(null,StreamSetup.preferences(s).maxHeight);assertEquals(60,StreamSetup.preferences(s).maxFps)
  s.changeResolution(1080);s.changeFps(30);s.changeBitrateMbps(80);s.changeCodec("hevc");s.changeHdr(false)
  val p=StreamSetup.preferences(s)
  assertEquals(1080,p.maxHeight);assertEquals(30,p.maxFps);assertEquals(80_000,p.bitrateKbps)
  assertEquals("hevc",p.codec.wire);assertFalse(p.hdr)
  assertEquals(1080,ClientSettings(prefs).resolution)
 }

 @Test fun checklist_names_and_extras_follow_the_family(){
  assertEquals(listOf("✕","○","□","△"),shortNames("dualsense").take(4))
  assertEquals("Create",shortNames("dualsense")[PadButton.SELECT])
  assertEquals("B",shortNames("switch_pro")[0])
  assertEquals(23,testButtons("dualsense_edge").size)
  assertEquals(19,testButtons("dualsense").size)
  assertEquals(17,testButtons("dualsense",extras=false).size)
  assertEquals(17,testButtons("xbox_series").size)
 }

 @Test fun a_host_reading_keeps_extras_and_clamps(){
  val r=parseReading(org.json.JSONObject("""{"state":"live","buttons":[2,0,0,0,0,0,0.5,0,0,0,0,0,0,0,0,0,0,1,1],"axes":[-3,0.5,0,0],"trail":[[0.1,0,0,0]],"touches":[null,{"x":0.2,"y":0.7}],"gyro":[180,0,0]}"""))
  assertEquals(19,r.buttons.size);assertEquals(1f,r.buttons[0]);assertEquals(-1f,r.axes[0])
  assertEquals(1,r.trail.size);assertEquals(null,r.touches[0]);assertEquals(0.7f,r.touches[1]!!.y)
  val t=PadTest();t.record(r)
  assertTrue(t.tested[PadButton.TOUCH]&&t.touched&&t.moved)
 }

 @Test fun sticks_measure_drift_and_circularity(){
  val t=PadTest()
  fun at(x:Float,y:Float)=PadReading(axes=floatArrayOf(x,y,0f,0f))
  t.record(at(0.05f,0f))
  assertEquals(0.05f,t.sticks[0].drift!!,1e-6f);assertEquals("Centred",sticksVerdict(t))
  assertEquals(null,circularity(t.sticks[0]))
  // A full circle at 0.9 of the reach: 10% error.
  for(i in 0 until 72){val a=i*2*Math.PI/72;t.record(at((0.9*Math.cos(a)).toFloat(),(0.9*Math.sin(a)).toFloat()))}
  assertEquals(0.1f,circularity(t.sticks[0])!!,1e-3f)
  t.record(at(0.12f,0f))
  assertEquals("Possible drift",sticksVerdict(t))
 }

 @Test fun a_local_pad_maps_canonical_bits_to_page_buttons(){
  val bits=(1 shl PadBit.SOUTH) or (1 shl PadBit.L2) or (1 shl PadBit.GUIDE) or
   (1 shl PadBit.TOUCHPAD) or (1 shl PadBit.MISC) or (1 shl PadBit.UP)
  val r=padReadingOf(bits,floatArrayOf(0.4f,0.3f),intArrayOf(1,-1),floatArrayOf(0.1f,0f,0f,0f))
  assertEquals(PadButton.MUTE+1,r.buttons.size)
  val on=r.buttons.indices.filter{r.buttons[it]==1f}
  // The UP bit is not read: the d-pad comes from its axis, here up and right.
  // The L2 bit is not read either: LT is the analog value.
  assertEquals(listOf(PadButton.SOUTH,PadButton.UP,PadButton.RIGHT,PadButton.HOME,PadButton.TOUCH,PadButton.MUTE),on)
  assertEquals(0.4f,r.buttons[PadButton.LT]);assertEquals(0.3f,r.buttons[PadButton.RT]);assertEquals(0.1f,r.axes[0])
 }

 /** The owner's pads: the bar followed the axis to about 7%, then jumped to 100% (Xbox), or jumped at the lightest touch (DualSense). */
 @Test fun a_trigger_bar_follows_the_axis_on_xbox_and_dualsense(){
  // Axes by number (android.view.MotionEvent): X 0, Y 1, Z 11, RZ 14, RX 12, RY 13, hat 15 and 16, GAS 22, BRAKE 23.
  fun reading(p:PadState)=padReadingOf(p.buttons,p.triggers,p.dpad,FloatArray(4))
  // Xbox over Bluetooth: BRAKE and GAS, which Android scales from 0..1023 to 0..1.
  val xbox=PadState(PadProfile(PadDevice(0x045e,0x0b13,"Xbox Wireless Controller",
   mapOf(0 to -1f,1 to -1f,11 to -1f,14 to -1f,23 to 0f,22 to 0f),flat=63f/1023f)))
  for(v in listOf(0.05f,0.2f,0.5f,0.9f)){
   xbox.axes{when(it){23->v;22->v/2;else->0f}}
   val r=reading(xbox)
   assertEquals(v,r.buttons[PadButton.LT],1e-6f);assertEquals(v/2,r.buttons[PadButton.RT],1e-6f)
  }
  // DualSense with no kernel driver: L2 and R2 on RX and RY (0..255 centred to -1..1), and its own L2 and R2 keys (scan 310, 311) from the lightest touch.
  val ds=PadState(PadProfile(PadDevice(0x054c,0x0ce6,"Wireless Controller",
   mapOf(0 to -1f,1 to -1f,11 to -1f,14 to -1f,12 to -1f,13 to -1f,15 to -1f,16 to -1f),hasButtonC=true)))
  ds.key(android.view.KeyEvent.KEYCODE_BUTTON_L1,310,true);ds.key(android.view.KeyEvent.KEYCODE_BUTTON_R1,311,true)
  for(raw in listOf(10,64,128,250)){
   val v=raw/255f*2-1
   ds.axes{when(it){12,13->v;else->0f}}
   val r=reading(ds)
   assertEquals((v+1)/2,r.buttons[PadButton.LT],1e-6f);assertEquals((v+1)/2,r.buttons[PadButton.RT],1e-6f)
  }
  // The digital button still reaches a game: only the page's bar ignores it.
  assertTrue(ds.buttons and (1 shl PadBit.L2)!=0)
 }

 @Test fun a_hold_fires_on_a_repeat_after_one_second_once(){
  assertFalse(holdReached(true,0,1000,5000))
  assertFalse(holdReached(true,3,1000,1999))
  assertTrue(holdReached(true,3,1000,2000))
  assertFalse(holdReached(true,4,0,9000))
  assertFalse(holdReached(false,0,1000,5000))
 }

 @Test fun triggers_measure_peak_and_release(){
  val t=PadTest()
  assertEquals("Not tested",triggersVerdict(t))
  fun lt(v:Float)=PadReading(buttons=FloatArray(17).also{it[PadButton.LT]=v})
  t.record(lt(0.6f));t.record(lt(0.9f));t.record(lt(0.05f))
  assertEquals(0.9f,t.triggers[0].peak);assertEquals(0.05f,t.triggers[0].release)
  assertEquals("Stops short of 100%",triggersVerdict(t))
  t.record(lt(1f));assertEquals("Full travel",triggersVerdict(t))
 }
}

class GamePanelTabsTest {
 @Test fun shoulder_buttons_step_through_the_tabs_and_go_round_the_ends(){
  val tabs=listOf("a","b","c")
  assertEquals("b",stepTab(tabs,"a",1))
  assertEquals("c",stepTab(tabs,"a",-1))
  assertEquals("a",stepTab(tabs,"c",1))
  // A tab the game no longer has steps from the first.
  assertEquals("c",stepTab(listOf("b","c"),"a",1))
  assertEquals("b",stepTab(listOf("b"),"b",1))
 }
}

class GameFactsTest {
 @Test fun library_entry_fields_become_about_rows_and_missing_ones_are_left_out(){
  val g=org.json.JSONObject("""{"launch_ready":false,"installed":true,"readiness_reason":"Needs Proton","version":"1.2","size":5368709120,"edition":"Deluxe",
   "description":"<p>Old &amp; gold</p>","info":{"summary":"Roguelike dungeon","year":2020,"genres":["Action","Indie"]}}""")
  val f=parseFacts(g)
  assertEquals("Roguelike dungeon",f.description)
  assertEquals(listOf(
   "Game" to listOf("Store" to "Steam","Edition" to "Deluxe","Version" to "1.2","Released" to "2020","Genres" to "Action, Indie"),
   "Installation" to listOf("Status" to "Installed","Size" to "5.0 GB","Host" to "GamingPc","Setup needed" to "Needs Proton"),
  ),aboutSections("steam",f,"GamingPc",true))
  val bare=parseFacts(org.json.JSONObject("""{"launch_ready":true,"readiness_reason":"x","description":"<p>Old &amp; gold</p>","info":{"year":null}}"""))
  assertEquals("Old & gold",bare.description)
  assertEquals(listOf("Game" to listOf("Store" to "PS5"),"Installation" to listOf("Status" to "Not installed")),aboutSections("ps5",bare,"",false))
  assertEquals("300 MB",sizeText(300L shl 20))
  assertEquals("",sizeText(0))
 }


}

class ClientSettingsTest {
 private fun tv(height:Int,fps:Int,codecs:List<String> =listOf("h264","hevc"))=DecodeSupport(codecs,height*16/9,height,fps,true,null)

 @Test fun resolution_follows_the_screen_and_never_exceeds_it(){
  assertEquals(listOf(720,1080),ClientSettings.resolutions(1080).map{it.value})
  assertEquals(listOf(720,1080,1440,2160),ClientSettings.resolutions(2160).map{it.value})
  assertEquals(listOf(720),ClientSettings.resolutions(480).map{it.value})
  assertEquals(2160,ClientSettings.resolution(0,2160))
  assertEquals(1080,ClientSettings.resolution(0,1200))
  assertEquals(1080,ClientSettings.resolution(2160,1080))
  assertEquals(720,ClientSettings.resolution(720,2160))
  assertTrue(ClientSettings.RESOLUTIONS.none{it.label=="Automatic"}&&ClientSettings.FRAME_RATES.none{it.label=="Automatic"})
 }

 @Test fun frame_rate_defaults_to_60_and_offers_120_only_when_the_tv_plays_it(){
  assertEquals(listOf(30,60),ClientSettings.frameRates(60).map{it.value})
  assertEquals(listOf(30,60,120),ClientSettings.frameRates(120).map{it.value})
  assertEquals(60,ClientSettings.frameRate(0,120))
  assertEquals(60,ClientSettings.frameRate(120,60))
  assertEquals(120,ClientSettings.frameRate(120,120))
 }

 @Test fun stream_preferences_are_capped_by_the_tv(){
  val s=ClientSettings(FakePrefs())
  // Unset: the screen's size (no cap) at 60.
  StreamSetup.preferences(s,tv(2160,120)).let{assertEquals(null,it.maxHeight);assertEquals(60,it.maxFps)}
  s.changeResolution(2160);s.changeFps(120);s.changeCodec("av1")
  StreamSetup.preferences(s,tv(2160,120)).let{assertEquals(null,it.maxHeight);assertEquals(120,it.maxFps);assertEquals(null,it.codec.wire)}
  // The same choices on a 1080p 60 TV: its own size, 60.
  StreamSetup.preferences(s,tv(1080,60)).let{assertEquals(null,it.maxHeight);assertEquals(60,it.maxFps)}
  s.changeResolution(1080);s.changeCodec("hevc")
  StreamSetup.preferences(s,tv(2160,120)).let{assertEquals(1080,it.maxHeight);assertEquals("hevc",it.codec.wire)}
  assertEquals(listOf("auto","h264","hevc"),ClientSettings.codecs(listOf("h264","hevc")).map{it.value})
 }

 @Test fun extensionMetadataComesFromTheHostList() {
  val list=parseExtensions("""{"extensions":[
   {"id":"kytyps5","name":"KytyPS5","version":"1.2.0","status":"ready","schema":[{"key":"video","type":"group"}]},
   {"id":"Bad Id","name":"Invalid"},{"id":"off","name":"Off","disabled":true,"status":"ready"},
   {"id":"broken","status":"error"}]}""")
  assertEquals(listOf("kytyps5","off","broken"),list.map{it.id})
  assertEquals(listOf("Ready","Off","Not working"),list.map{it.status})
  assertEquals("KytyPS5",list.first().name)
  assertEquals("1.2.0",list.first().version)
 }
}
