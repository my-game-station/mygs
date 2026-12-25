package app.mygs.core.stream

import app.mygs.core.panel.*
import app.mygs.core.settings.*
import app.mygs.receiver.DecodeSupport
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.receiver.StreamPreferences

/** Following the game's resolution: the event, the overlay row, More and the question. */
class ResolutionFollowTest {
 private val sup=DecodeSupport(listOf("h264","hevc","av1"),3840,2160,120,true,null,chroma444=true)
 private val t=TestPlayer.TITLE
 private fun status(mode:String,game:String="[3840,2160]",ask:Boolean=false)=
  """{"ok":true,"mygs_action":"resolution_status","mode":"$mode","game":$game,"stream":[1920,1080],"ask":$ask}"""
 private fun row(c:PlayContext)=playRows(PlayTab.PICTURE,c).first{it.key=="picture:resolution"}
 @Suppress("UNCHECKED_CAST")
 private fun pick(c:PlayContext)=row(c).spec as RowSpec.Pick<Any?>
 private val page=parsePage("""{"standard":{"display.resolution":{"level":"honoured","live":"next_launch","applier":"source","values":["1280x720","1920x1080"]}}}""")

 @Test fun theEventIsParsedAndTheLatestKept(){
  val st=ResolutionStatus.from(JSONObject(status("settings",ask=true)))!!
  assertEquals(ResolutionStatus("settings",3840 to 2160,1920 to 1080,true),st)
  assertEquals("Game 3840 × 2160 · stream 1920 × 1080",st.note)
  assertEquals("Hades renders 3840 × 2160. Stream it at that size?",st.question("Hades"))
  val unseen=ResolutionStatus.from(JSONObject(status("auto",game="null")))!!
  assertNull(unseen.game);assertFalse(unseen.ask);assertEquals("Stream 1920 × 1080",unseen.note);assertNull(unseen.question("Hades"))
  assertNull(ResolutionStatus.from(JSONObject("""{"mode":"auto","game":null}""")))
  val p=TestPlayer().playing()
  assertNull(p.resolution)
  p.control(status("settings"));p.control(status("auto",game="[1280,720]"))
  assertEquals("auto",p.resolution!!.mode);assertEquals(1280 to 720,p.resolution!!.game)
 }

 @Test fun theRowFollowsTheModeSaysWhatStreamsAndKeepsTheHostsValueAsTheGames(){
  val defaults=FakePrefs();val settings=ClientSettings(defaults);val games=GameStreamSettings(FakePrefs(),defaults)
  val pushed=mutableListOf<Set<String>>();games.changed={_,_,keys->pushed+=keys}
  val game=games.forGame(t,TestPlayer.GAME);val p=TestPlayer(game).playing();p.attached(width=1920,height=1080)
  val tv=PlayContext(p,settings,sup,game)
  val phone=PlayContext(p,settings,sup,game,phone=true,hz=listOf(60f))
  // Before the host says, the TV has no row without its page.
  assertTrue(playRows(PlayTab.PICTURE,tv).none{it.key=="picture:resolution"})
  p.control(status("auto"))
  for(c in listOf(tv,phone)){
   assertEquals(listOf("Follow the game","1280 × 720","1920 × 1080","2560 × 1440","3840 × 2160 (current screen)"),pick(c).choices.map{it.label})
   assertEquals("auto",pick(c).value)
   assertEquals("Game 3840 × 2160 · stream 1920 × 1080",row(c).status(c,emptyList()))
  }
  // Settings decides: its value shows. A fixed value is the game's own.
  settings.changeResolution(720)
  p.control(status("settings",game="null"))
  assertEquals("1280x720",pick(tv).value);assertEquals("Stream 1920 × 1080",row(tv).status(tv,emptyList()))
  game.changeExactResolution("2560x1440")
  p.control(status("fixed"))
  assertEquals("2560x1440",pick(phone).value)
  // A choice is one live request with the resolution alone.
  pushed.clear()
  pick(tv).change("auto")
  val sent=p.sent.last()
  assertEquals(LIVE_APPLY,sent.getString("type"))
  assertEquals(JSONObject().put("display.resolution","auto").toString(),sent.getJSONObject("values").toString())
  assertEquals("Applying",row(tv).status(tv,emptyList()))
  // The value the host saved becomes the game's own here, sent on to its host; Settings keeps its own.
  p.control("""{"ok":true,"mygs_action":"session.settings.apply","settings":{"applied":{"display.resolution":"1920x1080"},"values":{"display.resolution":"auto"}}}""")
  assertTrue(game.followGame);assertFalse(settings.followGame);assertEquals(720,settings.resolution)
  assertEquals("auto",games.values(t)["resolution"]);assertEquals(listOf(setOf("resolution")),pushed)
  pick(tv).change("current")
  p.control("""{"ok":true,"mygs_action":"session.settings.apply","settings":{"applied":{"display.resolution":"1920x1080"},"values":{"display.resolution":"current"}}}""")
  assertFalse(game.followGame);assertEquals(0,games.values(t)["resolution"])
  // The host stops following once the screen's own size is picked: the row shows the pick, not Follow the game.
  p.control(status("fixed"))
  assertEquals("current",pick(tv).value);assertEquals("3840 × 2160 (current screen)",pick(tv).choices.first{it.value==pick(tv).value}.label)
 }

 @Test fun moreOffersFollowTheGameAndSettingsNever(){
  val defaults=FakePrefs();val settings=ClientSettings(defaults);val games=GameStreamSettings(FakePrefs(),defaults)
  val idle=TestPlayer(settings)
  for(phone in listOf(false,true)){
   val game=games.forGame(t)
   val more=PlayContext(idle,settings,sup,game,phone=phone,hz=listOf(60f),page=page)
   @Suppress("UNCHECKED_CAST")
   fun resolution()=gameSettingsRows(PlayTab.PICTURE,more).first{it.key=="picture:resolution"}.spec as RowSpec.Pick<Any?>
   assertEquals("$phone","Follow the game",resolution().choices.first().label)
   resolution().change(FOLLOW_GAME)
   assertTrue(game.followGame);assertFalse(settings.followGame)
   assertEquals(FOLLOW_GAME,resolution().value)
   assertEquals("auto",games.values(t)["resolution"])
   // The host's value reads back as Follow the game.
   assertEquals(FOLLOW_GAME,HostGameValues.fromHost(JSONObject().put("display.resolution","auto"))["resolution"])
   games.reset(t)
  }
  // Settings' Resolution rows, TV and phone, and the overlay over Settings alone never offer it.
  val rows=(pictureRows(settings,sup,"TV")+phonePictureRows(settings,sup,ClientSettings.frameRates(sup.maxFps,listOf(60f)),60,120))
   .flatMap{it.all}.filter{it.key=="picture:resolution"}
  assertEquals(2,rows.size)
  assertTrue(rows.all{(it as RowSpec.Pick<*>).choices.none{c->c.value==FOLLOW_GAME||c.label=="Follow the game"}})
  assertTrue((row(PlayContext(idle,settings,sup,page=page)).spec as RowSpec.Pick<*>).choices.none{it.value==FOLLOW_GAME})
 }

 @Test fun theGamesRowMarksTheScreenOrAddsItAndCurrentSelectsIt(){
  val games=GameStreamSettings(FakePrefs(),FakePrefs());val settings=ClientSettings(FakePrefs())
  val four=parsePage("""{"standard":{"display.resolution":{"level":"honoured","live":"next_launch","applier":"source","values":["1280x720","1920x1080","2560x1440","3840x2160"]}}}""")
  val game=games.forGame(t)
  @Suppress("UNCHECKED_CAST")
  fun resolution(s:DecodeSupport)=gameSettingsRows(PlayTab.PICTURE,PlayContext(TestPlayer(settings),settings,s,game,page=four)).first{it.key=="picture:resolution"}.spec as RowSpec.Pick<Any?>
  assertEquals(listOf("Follow the game","1280 × 720","1920 × 1080","2560 × 1440","3840 × 2160 (current screen)"),resolution(sup).choices.map{it.label})
  assertEquals("current",resolution(sup).value)
  resolution(sup).change("1920x1080");assertEquals("1920x1080",resolution(sup).value)
  resolution(sup).change("current");assertEquals(0,game.resolution);assertEquals("current",resolution(sup).value)
  // A screen none of the sizes equals is one more entry of its own size, the default.
  val odd=DecodeSupport(listOf("h264"),1920,1200,60,true,null)
  assertEquals(listOf("Follow the game","1280 × 720","1920 × 1080","1920 × 1200 (current screen)"),resolution(odd).choices.map{it.label})
  assertEquals("current",resolution(odd).value)
 }

 @Test fun aLaunchOnFollowTheGameAsksForThisDevicesOwnSizeAsCurrentDisplayDoes(){
  val defaults=FakePrefs();val games=GameStreamSettings(FakePrefs(),defaults)
  val current=games.forGame(t).apply{saveLive(mapOf("display.resolution" to "current"))}
  val follow=GameStreamSettings(FakePrefs(),FakePrefs()).forGame(t).apply{changeExactResolution(FOLLOW_GAME)}
  assertTrue(follow.followGame);assertEquals(0,current.resolution)
  assertEquals(StreamSetup.preferences(current,sup).maxHeight,StreamSetup.preferences(follow,sup).maxHeight)
  assertNull(StreamSetup.preferences(follow,sup).maxHeight)
  // No exact mode is asked of the probe, the phone's or the TV's.
  var asked:Pair<Int,Int>?=1 to 1
  StreamSetup.savedPicture(follow,sup){_,size,_->asked=size;null}
  assertNull(asked);assertNull(follow.exactResolution)
 }

 @Test fun aLaunchOnFollowTheGameAsksTheHostToFollowAndOthersDoNot(){
  val follow=GameStreamSettings(FakePrefs(),FakePrefs()).forGame(t).apply{changeExactResolution(FOLLOW_GAME)}
  val fixed=GameStreamSettings(FakePrefs(),FakePrefs()).forGame(t).apply{changeExactResolution("1920x1080")}
  val probe={_:StreamPreferences,_:Pair<Int,Int>?,_:Int?->JSONObject().put("current",org.json.JSONArray(listOf(3840,2160)))}
  assertTrue(StreamSetup.savedPicture(follow,sup,probe=probe)!!.getBoolean("follow_game"))
  assertFalse(StreamSetup.savedPicture(fixed,sup,probe=probe)!!.has("follow_game"))
  assertFalse(StreamSetup.savedPicture(ClientSettings(FakePrefs()),sup,probe=probe)!!.has("follow_game"))
 }

 @Test fun theQuestionShowsOnceAndEachAnswerGoesToTheHost(){
  for(yes in listOf(true,false)){
   val p=TestPlayer().playing()
   p.control(status("settings"));assertNull(p.resolutionQuestion)
   p.control(status("settings",ask=true))
   assertEquals("Hades renders 3840 × 2160. Stream it at that size?",p.resolutionQuestion!!.question(t.name))
   // While it shows the overlay does not open.
   p.openMenu();assertFalse(p.menu)
   p.answerResolution(yes)
   assertNull(p.resolutionQuestion)
   val sent=p.sent.last()
   assertEquals(LIVE_APPLY,sent.getString("type"))
   assertEquals(JSONObject().put("display.resolution",if(yes)"auto" else "keep").toString(),sent.getJSONObject("values").toString())
   // Shown once: another ask in this session is not shown again.
   p.control(status("settings",ask=true));assertNull(p.resolutionQuestion)
  }
 }
}
