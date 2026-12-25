package app.mygs.core.stream

import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.panel.*
import app.mygs.core.settings.*
import app.mygs.receiver.DecodeSupport
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.receiver.Allowed

/** The play overlay's model: tabs, rows, the Advanced page and when each row's change applies. */
class PlayRowsTest {
 private val sup=DecodeSupport(listOf("h264","hevc","av1"),3840,2160,120,true,null,chroma444=true)
 private fun page(live:String="next_launch",level:String="honoured",upscaler:Boolean=false)=parsePage("""{"standard":{
  "display.resolution":{"level":"$level","live":"$live","applier":"source","values":["1280x720","1920x1080"]},
  "display.fps":{"level":"$level","live":"$live","applier":"source","values":[30,60]},
  "display.hdr":{"level":"$level","live":"$live","applier":"source"}${if(upscaler)""","perf.upscaling":{"level":"honoured","default":true},
  "perf.upscaler":{"level":"honoured","values":["dlss"]},"perf.render_scale":{"level":"honoured","choices":[{"value":50,"label":"Performance"},{"value":87,"label":"Quality"}],"default":87}""" else ""}}}""")
 private fun tv(player:StreamPlayer,s:ClientSettings,page:Page?=page())=PlayContext(player,s,sup,page=page)
 private val t=Title("a:x","Portal 2",listOf(Game("a","1".repeat(64),"Portal 2","name:portal 2",true,true,false,"steam",false,"620")))
 private class Phone(val defaults:FakePrefs=FakePrefs()){
  val settings=ClientSettings(defaults)
  val games=GameStreamSettings(FakePrefs(),defaults)
 }
 private fun phone(player:StreamPlayer,p:Phone,game:ClientSettings=p.games.forGame(t),page:Page?=null)=PlayContext(player,p.settings,sup,game,phone=true,hz=listOf(60f,120f),page=page)
 private fun keys(rows:List<PlayRow>,advanced:Boolean)=rows.filter{it.advanced==advanced}.map{it.key}

 @Test fun the_tabs_end_with_leave_and_the_phone_keeps_controls_first(){
  assertEquals(listOf(PlayTab.PICTURE,PlayTab.STREAM,PlayTab.SOUND,PlayTab.CONTROLS,PlayTab.INFO,PlayTab.LEAVE),PlayTab.order(phone=false))
  assertEquals(listOf(PlayTab.CONTROLS,PlayTab.PICTURE,PlayTab.STREAM,PlayTab.SOUND,PlayTab.INFO,PlayTab.LEAVE),PlayTab.order(phone=true))
  assertEquals(PlayTab.PICTURE,stepTab(PlayTab.order(false),PlayTab.LEAVE,1));assertEquals(PlayTab.LEAVE,stepTab(PlayTab.order(true),PlayTab.CONTROLS,-1))
  // Leave holds its two actions and no row.
  assertTrue(playRows(PlayTab.LEAVE,tv(TestPlayer().playing(),ClientSettings(FakePrefs()))).isEmpty())
 }

 @Test fun each_tab_is_one_flat_list_with_its_advanced_rows_last(){
  val s=ClientSettings(FakePrefs());val c=tv(TestPlayer(s).playing(),s)
  val picture=playRows(PlayTab.PICTURE,c)
  assertEquals(listOf("picture:resolution","picture:fps","picture:hdr","streaming:frame_pacing","streaming:match_refresh"),keys(picture,false))
  assertTrue(keys(picture,true).isEmpty())
  // Advanced rows come after the main ones, so a screen splits the list at the first.
  assertEquals(picture.map{it.advanced},picture.map{it.advanced}.sorted())
  val stream=playRows(PlayTab.STREAM,c)
  assertEquals(listOf("streaming:auto_bitrate","streaming:max_bitrate","streaming:codec","streaming:latency"),keys(stream,false))
  assertEquals(listOf("streaming:chroma","streaming:fec"),keys(stream,true))
  // Bitrate takes Maximum bitrate's place while Automatic is off, as in Settings.
  s.changeAutoBitrate(false)
  assertEquals(listOf("streaming:auto_bitrate","streaming:bitrate","streaming:codec","streaming:latency"),keys(playRows(PlayTab.STREAM,c),false))
  val sound=playRows(PlayTab.SOUND,c)
  assertEquals(listOf("streaming:stream_audio","streaming:audio_channels","streaming:microphone"),keys(sound,false))
  assertEquals(listOf("streaming:audio","streaming:system_audio_effects","streaming:audio_frame"),keys(sound,true))
  // TV input behaviour is fixed. Guide and typing are exposed only when available.
  assertTrue(playRows(PlayTab.CONTROLS,c).isEmpty())
  assertEquals(listOf("app:stats","streaming:stats_overlay"),playRows(PlayTab.INFO,c).map{it.key})
  s.changeStats(true)
  assertEquals(listOf("app:stats","app:stats_position","streaming:stats_overlay"),playRows(PlayTab.INFO,c).map{it.key})
  assertTrue((PlayTab.CONTROLS.let{playRows(it,c)}+playRows(PlayTab.INFO,c)).none{it.advanced})
  // Every row is the Settings row of the same key: its name and help are Settings' own.
  val settings=(pictureRows(s,sup,"TV")+streamingRows(s,sup,"TV")).flatMap{it.all}.associateBy{it.key}
  for(row in picture+stream+sound)settings[row.key]?.let{assertEquals(row.key,it.info.title,row.title)}
  // A TV that cannot show HDR, and one without a 4:4:4 decoder, are not offered those rows.
  val plain=PlayContext(c.player,s,sup.copy(hdr=false,chroma444=false),page=page())
  assertTrue(playRows(PlayTab.PICTURE,plain).none{it.key=="picture:hdr"||it.key=="streaming:chroma"})
 }

 @Test fun the_phone_adds_its_own_rows_and_keeps_the_settings_rows_for_the_picture(){
  val p=Phone();val c=phone(TestPlayer(p.settings).playing(),p)
  val picture=playRows(PlayTab.PICTURE,c)
  assertEquals(listOf("picture:resolution","picture:fps","picture:hdr","streaming:frame_pacing","streaming:match_refresh","app:picture_fit"),keys(picture,false))
  assertEquals(listOf("app:deadzone","app:swap_face_buttons","app:capture_mouse","app:touch_mode","app:touch_sensitivity"),playRows(PlayTab.CONTROLS,c).map{it.key})
  // The phone's frame rates follow its screen.
  @Suppress("UNCHECKED_CAST")
  assertTrue((picture.first{it.key=="picture:fps"}.spec as RowSpec.Pick<Int>).choices.any{it.value==120})
  // The values a game keeps of its own are marked; the rest are the phone's.
  assertEquals(GameStreamSettings.ROWS intersect playRows(c).map{it.key}.toSet(),playRows(c).filter{it.game}.map{it.key}.toSet())
  assertTrue(playRows(tv(c.player,p.settings)).none{it.game})
  // Announced upscaling rows show as the host keeps them.
  val up=playRows(PlayTab.PICTURE,phone(c.player,p,page=page(upscaler=true))).filter{it.key.startsWith("perf.")}
  assertEquals(listOf("Upscaling","Upscaler","Render quality"),up.map{it.title});assertTrue(up.all{it.spec is RowSpec.Link&&it.restartKey==null})
 }

 @Test fun each_row_says_when_its_change_applies(){
  val p=Phone();val player=TestPlayer(p.settings).playing()
  p.settings.changeStats(true)
  val rows=playRows(phone(player,p)).associateBy{it.key}
  val expected=mapOf(
   Applies.NOW to listOf("streaming:frame_pacing","streaming:match_refresh","app:picture_fit","app:stats","app:stats_position","streaming:stats_overlay",
    "app:capture_mouse","app:swap_face_buttons","app:deadzone","app:touch_mode","app:touch_sensitivity","streaming:microphone"),
   // An attach decides these, or this device's playback is built again with it.
   Applies.RECONNECT to listOf("streaming:auto_bitrate","streaming:max_bitrate","streaming:latency","streaming:fec","streaming:stream_audio","streaming:audio","streaming:system_audio_effects",
    "streaming:audio_frame"),
   // The host fixes these when the game starts.
   Applies.RESTART to listOf("picture:resolution","picture:fps","picture:hdr","streaming:chroma","streaming:codec","streaming:audio_channels"),
  )
  assertEquals(expected.values.flatten().toSet(),rows.keys)
  for((applies,list) in expected)for(key in list)assertEquals(key,applies,rows.getValue(key).applies)
  // Every restart row names the value a restart takes up, and nothing else does but Audio codec (Dolby).
  val restart=restartValues(p.settings).keys
  for(row in rows.values)if(row.applies==Applies.RESTART)assertEquals(row.key,row.key,row.restartKey)
  assertEquals(restart,rows.values.mapNotNull{it.restartKey}.toSet())
  assertEquals(setOf("streaming:audio"),rows.values.filter{it.applies!=Applies.RESTART&&it.restartKey!=null}.map{it.key}.toSet())
  // The classes agree with what Settings says of each row.
  for(row in rows.values)if(row.applies==Applies.RESTART)assertTrue(row.key,NEXT_LAUNCH in row.spec.info.facts)
  for(row in rows.values)if(row.applies==Applies.RECONNECT)assertTrue(row.key,NEXT_STREAM in row.spec.info.facts)
 }

 /** Settings and the overlay agree on where a row lives, and on which rows are Advanced. */
 @Test fun the_overlay_puts_each_row_where_settings_has_it(){
  for(isPhone in listOf(false,true)){
   val p=Phone();p.settings.changeStats(true);val player=TestPlayer(p.settings).playing()
   val c=if(isPhone)phone(player,p) else tv(player,p.settings)
   val s=p.settings
   val picture=if(isPhone)phonePictureRows(s,sup,ClientSettings.frameRates(sup.maxFps,listOf(60f,120f)),60,120) else pictureRows(s,sup,"TV")
   val stream=streamingRows(s,sup,c.device)
   val home=picture.flatMap{it.all}.associate{it.key to PlayTab.PICTURE}+
    stream.filter{it.id!="audio"}.flatMap{it.all}.associate{it.key to PlayTab.STREAM}+
    stream.filter{it.id=="audio"}.flatMap{it.all}.associate{it.key to PlayTab.SOUND}+
    (if(isPhone)phoneInputRows(s){} else emptyList()).flatMap{it.all}.associate{it.key to PlayTab.CONTROLS}+
    playingRows(s).all.associate{it.key to PlayTab.INFO}
   val advanced=(picture+stream).flatMap{it.advanced}.map{it.key}.toSet()
   var seen=0
   for(tab in PlayTab.entries)for(row in playRows(tab,c)){
    val where=home[row.key]?:continue
    seen++
    assertEquals("${c.device} ${row.key}",where,tab)
    assertEquals("${c.device} ${row.key}",row.key in advanced,row.advanced)
   }
   assertTrue(seen>15)
   // Every Streaming row of Settings is in the overlay too, and Frame pacing and Match refresh rate are Picture in both.
   val overlay=playRows(c).map{it.key}.toSet()
   assertEquals(emptySet<String>(),stream.flatMap{it.all}.map{it.key}.toSet()-overlay)
   assertEquals(listOf(PlayTab.PICTURE,PlayTab.PICTURE),listOf("streaming:frame_pacing","streaming:match_refresh").map(home::get))
  }
 }

 @Test fun the_tv_classes_the_picture_by_the_hosts_page(){
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing();player.attached(width=1920,height=1080,fps=60)
  fun picture(page:Page?)=playRows(PlayTab.PICTURE,tv(player,s,page)).associateBy{it.key}
  // Live on the page: the running game changes, nothing is owed, a typed size has no place.
  val live=picture(page("live"))
  for(key in listOf("picture:resolution","picture:fps")){
   assertEquals(Applies.NOW,live.getValue(key).applies);assertNull(live.getValue(key).restartKey)
  }
  assertEquals("display.resolution",live.getValue("picture:resolution").liveKey);assertEquals("display.fps",live.getValue("picture:fps").liveKey)
  // HDR never changes on a running game.
  assertEquals(Applies.RESTART,live.getValue("picture:hdr").applies);assertEquals("picture:hdr",live.getValue("picture:hdr").restartKey)
  // Every other class of the page is a restart here: a reattach keeps the launch's picture.
  for(wire in listOf("reconnect","restart","next_launch")){
   val rows=picture(page(wire))
   for(key in listOf("picture:resolution","picture:fps")){
    assertEquals("$wire $key",Applies.RESTART,rows.getValue(key).applies);assertNull(rows.getValue(key).liveKey)
   }
   // The game sets its own size: the row is read only and owes no restart; Frame rate still saves the cap.
   assertNull(rows.getValue("picture:resolution").restartKey);assertTrue(rows.getValue("picture:resolution").spec is RowSpec.Link)
   assertEquals("picture:fps",rows.getValue("picture:fps").restartKey)
  }
  // A fixed value is shown, not offered.
  val fixed=picture(page(level="fixed"))
  assertTrue(fixed.getValue("picture:resolution").spec is RowSpec.Link&&fixed.getValue("picture:hdr").spec is RowSpec.Link)
  // What the page does not support, and everything before the page arrives, stays hidden.
  for(none in listOf(null,page(level="unsupported"))){
   val rows=picture(none)
   assertEquals(listOf("streaming:frame_pacing","streaming:match_refresh"),rows.values.map{it.key})
  }
  // The source refused live changes: the rows are for the next start again.
  player.live!!.begin(JSONObject().put("display.fps",30))
  player.control("""{"mygs_action":"session.settings.apply","ok":false,"error":{"code":"unsupported"}}""")
  assertEquals(Applies.RESTART,picture(page("live")).getValue("picture:fps").applies)
 }

 @Test fun video_codec_applies_now_only_where_the_host_changes_it_in_place(){
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing();player.attached(codec="hevc")
  fun codec()=playRows(PlayTab.STREAM,tv(player,s)).first{it.key=="streaming:codec"}
  assertEquals(Applies.RESTART,codec().applies);assertEquals("streaming:codec",codec().restartKey)
  player.control("""{"mygs_action":"live_codec","supported":true}""")
  val live=codec()
  assertEquals(Applies.NOW,live.applies);assertEquals(LIVE_CODEC_KEY,live.liveKey);assertNull(live.restartKey)
  // Auto is always offered and names the running stream's codec; the saved choice is Auto, so it is the value.
  @Suppress("UNCHECKED_CAST")
  fun pick()=codec().spec as RowSpec.Pick<String>
  assertEquals("auto",pick().value);assertEquals(listOf("auto","h264","hevc","av1"),pick().choices.map{it.value})
  assertEquals("Auto (HEVC)",pick().choices.first().label)
  // A codec chosen here goes to the host for this session and is not saved.
  player.live!!.begin(JSONObject().put(LIVE_CODEC_KEY,"h264"))
  assertEquals("Applying",codec().status(tv(player,s),emptyList()))
  player.control("""{"mygs_action":"session.settings.apply","ok":true,"settings":{"applied":{"streaming.video_codec":"h264"}}}""")
  player.control("""{"mygs_action":"stream_format","ok":true,"width":1920,"height":1080,"fps":60,"codec":"h264"}""")
  assertEquals("h264",pick().value);assertEquals("auto",s.codec)
  // Auto did not choose H.264: it keeps naming what it chose last.
  assertEquals("Auto (HEVC)",pick().choices.first().label)
  // Auto again: the host changes nothing, and the row shows the choice is the host's.
  player.live!!.begin(JSONObject().put(LIVE_CODEC_KEY,"auto"))
  player.control("""{"mygs_action":"session.settings.apply","ok":true,"settings":{"applied":{"streaming.video_codec":"auto"}}}""")
  assertEquals("auto",pick().value);assertEquals("h264",player.facts?.codec)
  // A fixed saved codec shows as itself, with Auto still offered.
  val fixedSettings=ClientSettings(FakePrefs()).apply{changeCodec("hevc")};val fixedPlayer=TestPlayer(fixedSettings).playing();fixedPlayer.attached(codec="hevc")
  fixedPlayer.control("""{"mygs_action":"live_codec","supported":true}""")
  (playRows(PlayTab.STREAM,tv(fixedPlayer,fixedSettings)).first{it.key=="streaming:codec"}.spec as RowSpec.Pick<*>).let{assertEquals("hevc",it.value);assertEquals("auto",it.choices.first().value);assertEquals("Auto",it.choices.first().label)}
  // Where the host does not change it in place, the Settings row names the running codec too, and a stream on Auto is remembered for Settings.
  assertEquals("hevc",s.lastCodec)
  assertEquals("Auto (HEVC)",streamingRows(ClientSettings(FakePrefs()).also{it.noteCodec("hevc")},sup,"TV").first().rows.first{it.key=="streaming:codec"}.let{(it as RowSpec.Pick<*>).choices.first().label})
 // The phone the same: no restart owed for a codec the host changes in place.
  val p=Phone();val phonePlayer=TestPlayer(p.settings).playing();phonePlayer.attached(codec="hevc")
  fun phoneCodec()=playRows(PlayTab.STREAM,phone(phonePlayer,p)).first{it.key=="streaming:codec"}
  assertEquals(Applies.RESTART,phoneCodec().applies)
  phonePlayer.control("""{"mygs_action":"live_codec","supported":true}""")
  assertEquals(Applies.NOW,phoneCodec().applies);assertEquals(LIVE_CODEC_KEY,phoneCodec().liveKey);assertNull(phoneCodec().restartKey)
 }

 @Test fun a_device_that_only_watches_gets_nothing_that_reconnects_restarts_or_reaches_the_game(){
  val s=ClientSettings(FakePrefs());val viewer=TestPlayer(s)
  viewer.relaunch={null};viewer.adopt(1,TestPlayer.HOST,JSONObject(TestPlayer.DISPLAY))
  viewer.phase=Phase.Starting(TestPlayer.TITLE,TestPlayer.GAME,"Resuming");viewer.startRequest(TestPlayer.GAME,JSONObject(TestPlayer.DISPLAY),null)
  viewer.phase=Phase.Asking(TestPlayer.TITLE,TestPlayer.GAME,"game-on-other-screen","Hades","TV","g","tv",viewers=true)
  viewer.watch()
  viewer.control("""{"ok":true,"mygs_action":"watch","media_state":"streaming","video":{"codec":"hevc","width":1920,"height":1080,"fps":60}}""")
  viewer.control("""{"mygs_action":"live_codec","supported":true}""")
  s.changeStats(true)
  val c=PlayContext(viewer,s,sup,page=page("live",upscaler=true),keyboard={},paste={})
  val rows=playRows(c)
  assertEquals(listOf("streaming:frame_pacing","streaming:match_refresh","app:stats","app:stats_position","streaming:stats_overlay"),rows.map{it.key})
  assertTrue(rows.all{it.applies==Applies.NOW&&it.restartKey==null&&it.liveKey==null})
  // No prompt either, whatever is saved meanwhile.
  s.changeHdr(false)
  assertTrue(restartPrompt(c).isEmpty());assertTrue(pendingRestart(c).isEmpty())
 }

 @Test fun on_the_phone_a_device_row_reaches_the_object_the_play_screen_reads(){
  val p=Phone();val game=p.games.forGame(t);val c=phone(TestPlayer(game).playing(),p,game)
  @Suppress("UNCHECKED_CAST")
  fun <T> pick(key:String)=playRows(c).first{it.key==key}.spec as RowSpec.Pick<T>
  fun toggle(key:String)=playRows(c).first{it.key==key}.spec as RowSpec.Toggle
  // Frame pacing is the game's now; the playing values follow at once and Settings keep theirs.
  pick<String>("streaming:frame_pacing").change("off")
  assertEquals("off",game.framePacing);assertEquals("auto",p.settings.framePacing);assertEquals("auto",ClientSettings(p.defaults).framePacing)
  assertTrue(p.games.custom(t,"streaming:frame_pacing"))
  pick<String>("streaming:match_refresh").change("off")
  assertFalse(game.matchRefresh);assertTrue(p.settings.matchRefresh)
  // What an attach and the playback read from the playing values follows.
  toggle("streaming:stream_audio").change(false);toggle("streaming:system_audio_effects").change(true)
  assertFalse(StreamSetup.attach(game).getBoolean("audio"));assertTrue(StreamSetup.Playback.of(game).audioEffects)
  // A game's own value stays the game's.
  pick<String>("streaming:fec").change("off")
  assertFalse(game.fec);assertTrue(p.settings.fec);assertTrue(p.games.custom(t))
 }

 /**
  * the game page's More menu holds exactly the overlay's rows with a saved value, on the phone and on
  * the TV, built while the game is not playing. A saved row the overlay gains that is not a game's own fails here.
  */
 @Test fun more_holds_every_saved_overlay_row_and_nothing_else(){
  val p=Phone();p.settings.changeStats(true)
  val idle=TestPlayer(p.settings)
  val contexts=listOf(phone(idle,p,page=page()),PlayContext(idle,p.settings,sup,p.games.forGame(t),page=page()))
  for(c in contexts){
   val saved=PlayTab.entries.associateWith{tab->playRows(tab,c).filter{it.spec !is RowSpec.Link&&it.liveKey==null}.map{it.key}}.filterValues{it.isNotEmpty()}
   assertEquals(c.device,saved,PlayTab.entries.associateWith{tab->gameSettingsRows(tab,c).map{it.key}}.filterValues{it.isNotEmpty()})
   assertEquals(c.device,PlayTab.order(c.phone).filter{it in saved},gameSettingsTabs(c))
   // Advanced where the overlay has it.
   for(tab in gameSettingsTabs(c))assertEquals(playRows(tab,c).filter{it.game}.map{it.advanced},gameSettingsRows(tab,c).map{it.advanced})
  }
  // The TV's own picture rows are the game's too; a host that fixes them leaves them out.
  assertEquals(listOf("picture:resolution","picture:fps","picture:hdr"),gameSettingsRows(PlayTab.PICTURE,contexts[1]).map{it.key}.take(3))
  assertTrue(gameSettingsRows(PlayTab.PICTURE,PlayContext(idle,p.settings,sup,p.games.forGame(t),page=page(level="fixed"))).none{it.key.startsWith("picture:")})
  // Device rules hold as in the overlay: no HDR or 4:4:4 where this device cannot show them, touch rows on the phone only.
  val plain=PlayContext(idle,p.settings,sup.copy(hdr=false,chroma444=false),p.games.forGame(t),page=page())
  assertTrue(PlayTab.entries.flatMap{gameSettingsRows(it,plain)}.none{it.key=="picture:hdr"||it.key=="streaming:chroma"})
  assertTrue(gameSettingsRows(PlayTab.CONTROLS,contexts[1]).none{it.key.startsWith("app:touch")})
  assertTrue(gameSettingsRows(PlayTab.CONTROLS,contexts[0]).any{it.key=="app:touch_mode"})
  // A change from More is the game's own on the TV too.
  (gameSettingsRows(PlayTab.SOUND,contexts[1]).first{it.key=="streaming:microphone"}.spec as RowSpec.Toggle).change(true)
  assertTrue(p.games.forGame(t).microphone);assertFalse(p.settings.microphone)
 }

 @Test fun every_game_row_edits_a_value_the_game_keeps_of_its_own(){
  val p=Phone()
  fun change(spec:RowSpec){
   @Suppress("UNCHECKED_CAST")
   when(spec){
    is RowSpec.Toggle->spec.change(!spec.value)
    is RowSpec.Pick<*>->(spec as RowSpec.Pick<Any?>).let{s->s.change(s.choices.first{it.value!=s.value}.value)}
    is RowSpec.Slider->spec.change(spec.range.ticks?.first{it!=spec.value}?:(spec.value+spec.range.step))
    is RowSpec.Entry->assertNull(spec.save(if(spec.fields.size==2)listOf("1280","720") else listOf("75")))
    is RowSpec.Link,is RowSpec.Locked->Unit
   }
  }
  val seen=HashSet<String>();val player=TestPlayer().playing()
  // The bar on, to meet Bar position.
  p.settings.changeStats(true)
  // Automatic bitrate on and off, to meet both Maximum bitrate and Bitrate.
  for(auto in listOf(true,false)){
   p.settings.changeAutoBitrate(auto);p.games.reset(t)
   for(key in playRows(phone(player,p)).filter{it.game}.map{it.key}){
    p.games.reset(t);assertFalse(p.games.custom(t))
    change(playRows(phone(player,p)).first{it.key==key}.spec)
    assertTrue(key,p.games.custom(t));seen+=key
   }
  }
  assertEquals(GameStreamSettings.ROWS,seen)
  assertEquals(RegistryDefaults.FEC,ClientSettings(p.defaults).fecMode)
 }

 @Test fun a_controls_row_sets_the_player_at_once(){
  val p=Phone();val player=TestPlayer(p.settings).playing();val c=phone(player,p)
  (playRows(PlayTab.CONTROLS,c).first{it.key=="app:swap_face_buttons"}.spec as RowSpec.Toggle).change(true)
  assertTrue(player.input.swapFaceButtons&&c.game.swapFaceButtons)
  (playRows(PlayTab.CONTROLS,c).first{it.key=="app:deadzone"}.spec as RowSpec.Slider).change(15)
  assertEquals(0.15f,player.input.deadZone);assertEquals(15,c.game.deadzone);assertEquals(5,p.settings.deadzone)
  // Keyboard and Paste as typing are there only while the host types text, and only where the app passes them.
  assertTrue(playRows(PlayTab.CONTROLS,PlayContext(player,p.settings,sup,keyboard={},paste={})).none{it.key.startsWith("controls:")})
  player.attached();player.input.allowed=Allowed(keyboard=true)
  player.control("""{"mygs_action":"text_input","supported":true}""")
  var opened=0
  val text=playRows(PlayTab.CONTROLS,PlayContext(player,p.settings,sup,keyboard={opened++},paste={})).filter{it.key.startsWith("controls:")}
  assertEquals(listOf("Keyboard","Paste as typing"),text.map{it.title})
  (text.first().spec as RowSpec.Link).open!!();assertEquals(1,opened)
  assertTrue(playRows(PlayTab.CONTROLS,c).none{it.key.startsWith("controls:")})
  // Guide button: where the app passes it, before the text rows; the row runs it.
  var guided=0
  val withGuide=playRows(PlayTab.CONTROLS,PlayContext(player,p.settings,sup,guide={guided++},keyboard={},paste={})).filter{it.key.startsWith("controls:")}
  assertEquals(listOf("Guide button","Keyboard","Paste as typing"),withGuide.map{it.title})
  (withGuide.first().spec as RowSpec.Link).open!!();assertEquals(1,guided)
 }

 @Test fun the_microphone_row_applies_at_once(){
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing()
  val asked=ArrayList<Boolean>()
  val c=PlayContext(player,s,sup,page=page(),microphone={asked+=it})
  (playRows(PlayTab.SOUND,c).first{it.key=="streaming:microphone"}.spec as RowSpec.Toggle).change(true)
  assertEquals(listOf(true),asked);assertTrue(s.microphone)
 }

 @Test fun a_pending_row_says_after_restart_and_the_prompt_names_each_value_once(){
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing();player.relaunch={null}
  val c=tv(player,s)
  assertTrue(pendingRestart(c).isEmpty());assertTrue(restartPrompt(c).isEmpty())
  s.changeHdr(false);s.changeExactResolution("1280x720");s.changeLatency("quality")
  val pending=pendingRestart(c)
  // A saved size is not pending: the game sets its own.
  assertEquals(listOf("picture:hdr"),pending.map{it.key})
  assertEquals(listOf("HDR"),restartPrompt(c).map{it.title})
  val rows=playRows(c).associateBy{it.key}
  assertEquals(RestartWords.STATUS,rows.getValue("picture:hdr").status(c,pending))
  assertEquals("Change it in the game's video settings",rows.getValue("picture:resolution").status(c,pending))
  // A reconnect row has no status: it applies when the overlay closes.
  assertNull(rows.getValue("streaming:latency").status(c,pending));assertNull(rows.getValue("picture:fps").status(c,pending))
  // Later: the status stays, the prompt goes until another restart value changes.
  restartLater(c)
  assertTrue(restartPrompt(c).isEmpty());assertEquals(1,pendingRestart(c).size)
  s.changeCodec("av1")
  assertEquals(listOf("HDR","Video codec"),restartPrompt(c).map{it.title})
  // A device that cannot restart the game is never asked.
  player.relaunch=null
  assertTrue(restartPrompt(c).isEmpty());assertEquals(2,pendingRestart(c).size)
 }

 @Test fun a_row_put_back_to_what_the_game_runs_with_owes_no_restart(){
  // The TV's Resolution is read only (the game sets its size); its Frame rate is checked below.
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing();player.relaunch={null};player.attached(width=1920,height=1080)
  val c=tv(player,s)
  @Suppress("UNCHECKED_CAST")
  fun <T> pick(c:PlayContext,key:String)=playRows(c).first{it.key==key}.spec as RowSpec.Pick<T>
  // Frame rate unset (0) is 60: 30 and back to 60 owes nothing.
  pick<Int>(c,"picture:fps").change(30);pick<Int>(c,"picture:fps").change(60)
  assertEquals(60,s.fps);assertTrue(pendingRestart(c).isEmpty())
  // The phone: a height its screen takes up is the screen's own, and its Frame rate the same.
  val p=Phone();val game=p.games.forGame(t);val ph=phone(TestPlayer(game).playing().also{it.relaunch={null}},p,game)
  pick<Int>(ph,"picture:resolution").change(720);pick<Int>(ph,"picture:resolution").change(2160)
  pick<Int>(ph,"picture:fps").change(120);pick<Int>(ph,"picture:fps").change(60)
  assertTrue(pendingRestart(ph).isEmpty());assertTrue(restartPrompt(ph).isEmpty())
  // Another size is still owed.
  pick<Int>(ph,"picture:resolution").change(1080)
  assertEquals(listOf("Resolution"),restartPrompt(ph).map{it.title})
 }

 @Test fun a_live_row_says_applying_and_then_why_it_failed(){
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing();player.attached()
  val c=tv(player,s,page("live"))
  fun fps()=playRows(PlayTab.PICTURE,c).first{it.key=="picture:fps"}
  assertNull(fps().status(c,emptyList()))
  player.live!!.begin(JSONObject().put("display.fps",30))
  assertEquals("Applying",fps().status(c,emptyList()))
  player.control("""{"mygs_action":"session.settings.apply","ok":false,"error":{"code":"busy"}}""")
  assertEquals("The host is busy. Try again",fps().status(c,emptyList()))
 }

 @Test fun resolution_shows_the_streamed_size_and_is_read_only_where_the_game_sets_it(){
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing();player.relaunch={null};player.attached(width=1920,height=1080)
  s.changeExactResolution("1280x720")
  val c=tv(player,s)
  fun row(c:PlayContext)=playRows(PlayTab.PICTURE,c).first{it.key=="picture:resolution"}
  // Not the saved 1280x720: what this device receives, with nothing to open and no restart owed.
  (row(c).spec as RowSpec.Link).let{assertEquals("1920 × 1080",it.value);assertNull(it.open)}
  assertEquals(GAME_SIZE_NOTE,row(c).status(c,pendingRestart(c)));assertTrue(restartPrompt(c).isEmpty())
  // The game changed its size: the host's new stream format is the row's value.
  player.control("""{"mygs_action":"stream_format","ok":true,"width":2560,"height":1440,"fps":60}""")
  assertEquals("2560 × 1440",(row(c).spec as RowSpec.Link).value)
  // Live on the page: the row is offered as before.
  assertTrue(row(tv(player,s,page("live"))).spec is RowSpec.Pick<*>);assertNull(row(tv(player,s,page("live"))).note)
  // The phone: its Settings row until the page arrives and where the page is live, else read only too.
  val p=Phone();val game=p.games.forGame(t);val phonePlayer=TestPlayer(game).playing().also{it.relaunch={null};it.attached(width=2400,height=1080)}
  assertTrue(row(phone(phonePlayer,p,game)).spec is RowSpec.Pick<*>)
  assertTrue(row(phone(phonePlayer,p,game,page("live"))).spec is RowSpec.Pick<*>)
  val fixed=phone(phonePlayer,p,game,page())
  assertEquals("2400 × 1080",(row(fixed).spec as RowSpec.Link).value);assertEquals(GAME_SIZE_NOTE,row(fixed).status(fixed,emptyList()))
  game.changeResolution(720)
  assertTrue(restartPrompt(fixed).isEmpty())
 }

 @Test fun frame_rate_shows_the_cap_and_the_rate_presented_now(){
  assertEquals("Frame rate",withNow("Frame rate",null));assertEquals("Frame rate (43)",withNow("Frame rate",43))
  var saved=0
  val pick=RowSpec.Pick("picture:fps",SettingInfo("Frame rate",""),listOf(Choice(30,"30"),Choice(60,"60")),60){saved=it}.showingNow(43) as RowSpec.Pick<Int>
  // The live rate sits beside the title; the list and the value keep the cap alone.
  assertEquals("Frame rate (43)",pick.info.title);assertEquals(listOf("30","60"),pick.choices.map{it.label});assertEquals(60,pick.value)
  pick.change(30);assertEquals(30,saved)
  val link=RowSpec.Link("picture:fps",SettingInfo("Frame rate",""),"60").showingNow(43) as RowSpec.Link
  assertEquals("Frame rate (43)",link.info.title);assertEquals("60",link.value)
  // Nothing measured yet (no sample): the overlay's row shows the cap alone.
  val s=ClientSettings(FakePrefs());val player=TestPlayer(s).playing();player.attached()
  val row=playRows(PlayTab.PICTURE,tv(player,s)).first{it.key=="picture:fps"}.spec as RowSpec.Pick<*>
  assertEquals("Frame rate",row.info.title)
 }
}
