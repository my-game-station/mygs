package app.mygs.phone.shots

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.view.KeyEvent
import app.mygs.core.library.Filters
import app.mygs.core.library.HostStatus
import app.mygs.core.library.LauncherNeeded
import app.mygs.core.library.Show
import app.mygs.core.library.Title
import app.mygs.core.library.libraryFilters
import app.mygs.core.settings.ClientSettings
import app.mygs.core.stream.CloudSide
import app.mygs.core.stream.EndTone
import app.mygs.core.stream.HostStats
import app.mygs.core.stream.LaunchQuestion
import app.mygs.core.stream.LaunchSteps
import app.mygs.core.stream.PerfSample
import app.mygs.core.stream.Phase
import app.mygs.core.stream.ResolutionStatus
import app.mygs.core.stream.StreamFacts
import app.mygs.core.virtual.ControllerChoice
import app.mygs.core.virtual.OnScreen
import app.mygs.core.virtual.Template
import app.mygs.core.virtual.newController
import app.mygs.phone.PhoneNav
import app.mygs.phone.Route
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File
import app.mygs.core.stream.StreamSetup
import app.mygs.receiver.HapticSettings
import app.mygs.core.asks.HostAsk
import app.mygs.core.asks.AskCenter
import app.mygs.core.asks.AskToast
import app.mygs.core.asks.JoinAsk

/**
 * Test hook (compiled only with -PmygsTestHooks=true): every screen of the phone app drawn to PNGs with
 * made-up data, by the app's own screens, for the UI review; no device, no network. One class per size and language,
 * each in its own process: `./gradlew :phone:testDebugUnitTest -PmygsTestHooks=true -PjoinShots=<dir> --tests '*ScreenShots*'`.
 * `<dir>/<set>/faults.txt` lists cut-off texts and small targets per picture; `failed.txt` what could not be drawn.
 */
@RunWith(org.robolectric.RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk=[35],application=Application::class,shadows=[PageCopy::class])
abstract class ScreenShots(private val set:String,private val size:String,private val language:String="en",private val only:Set<String>?=null) {
 private val dir=File(System.getProperty("joinShots")?:"build/screen-shots",set)
 /** `<dir>/only.txt`: the starts of the names to draw, one a line; without it, all. */
 private val some=File(dir,"../only.txt").takeIf{it.exists()}?.readLines()?.filter{it.isNotBlank()}
 private val failed=mutableListOf<String>()
 private val faults=mutableListOf<String>()
 private val ar=language=="ar"

 private fun shot(name:String,world:World,pad:Boolean=false,motion:Boolean=false,settings:(ClientSettings)->Unit={},act:Stage.()->Unit={}){
  if(only!=null&&name.substringBefore('-') !in only||some?.none(name::startsWith)==true)return
  var stage:Stage?=null
  try{
   stage=Stage.open(world,size,language,pad,motion,settings)
   stage.act();settle(600,6)
   stage.faults().forEach{faults+="$name: $it"}
   stage.bitmap().save(File(dir,"$name.png"))
  }catch(e:Throwable){failed+="$name: ${generateSequence(e){it.cause}.joinToString(" < ").take(700)} ${e.stackTrace.take(6).joinToString(" < "){"${it.fileName}:${it.lineNumber}"}}"}
  finally{runCatching{stage?.close()}.onFailure{faults+="$name: closing it threw $it"}}
 }
 private fun Stage.title(name:String="Hollow Pines"):Title=app.model.titles.first{it.name==name}
 private fun Stage.game(name:String="Hollow Pines"){app.go(Route.Game(title(name).key));settle(1600,12)}
 private fun Stage.more(tab:String?=null){app.nav.gameSheet=PhoneNav.PANEL;settle();if(tab!=null)tap(tab)}
 private fun Stage.settings(cat:String){app.nav.settingsCat=cat;app.nav.settingsOpen=true;app.go(Route.Settings);settle(1600,12)}
 /** The play screen with a stream of "Starfall Rally" that never was. */
 private fun Stage.play(phase:(Title)->Phase={Phase.Playing(it,it.copies.first())},screen:OnScreen=OnScreen.ON){
  val t=title("Starfall Rally")
  app.player.force("phase",phase(t))
  app.player.session.begin(ControllerChoice(screen,app.virtuals.all().first()));app.player.session.foreground()
  app.player.force("display",StreamSetup.SessionDisplay(org.json.JSONObject()).also{it.facts=StreamFacts("HEVC",2560,1440,60,true,42_000)})
  app.player.force("perf",PerfSample(fps=60,mbps=41.8,decodeMs=4.2,presentMs=6.1,latencyMs=11.4,decoder="c2.made.hevc",lowFps=57.0,worstFrameMs=21.0,captureMs=1.2,hostMs=3.4,rttMs=4.0))
  app.player.force("hostStats",HostStats(cpuPct=34.0,cpuTemp=61.0,gpuPct=78.0,gpuTemp=66.0,vramUsedMb=9100,vramTotalMb=24000,ramUsedMb=14000,ramTotalMb=32000))
  app.go(Route.Playing);settle(1600,12)
 }
 private val dpad=KeyEvent.KEYCODE_DPAD_DOWN
 private val right=KeyEvent.KEYCODE_DPAD_RIGHT
 private val a=KeyEvent.KEYCODE_BUTTON_A
 private val empty=World(listOf(Made.library(0)))

 @Test fun draw(){
  // The Library.
  shot("lib01-library",Made.ONE)
  shot("lib02-two-hosts",Made.TWO)
  shot("lib03-scrolled",Made.TWO){scroll(900f)}
  shot("lib04-focus",Made.TWO,pad=true)
  shot("lib05-focus-edge",Made.TWO,pad=true){press(right,right,right,right,right)}
  shot("lib07-focus-moved",Made.TWO,pad=true){val on=if(ar)KeyEvent.KEYCODE_DPAD_LEFT else right;press(on,on,on,on);rest()}
  shot("lib09-long-name",Made.TWO){app.chosen=title(Made.LONG).key;settle();rest()}
  shot("lib10-filter",Made.TWO){app.filterOpen=true}
  shot("lib11-filter-focus",Made.TWO,pad=true){press(KeyEvent.KEYCODE_BUTTON_X)}
  shot("lib12-filter-list",Made.TWO){app.filterOpen=true;settle();tap("Sort by")}
  shot("lib13-filter-end",Made.TWO){app.filterOpen=true;settle();scroll()}
  shot("lib14-search",Made.TWO){
   app.searching=true;settle();app.query="mo";settle(2000,20)
   check(!shows("Hollow Pines")){"the page still names a game the search left out; Play is for it"}
  }
  shot("lib15-search-none",Made.TWO){app.searching=true;settle();app.query="zzz"}
  shot("lib16-filter-none",Made.TWO){libraryFilters=Filters(source="epic",favorites=true)}
  shot("lib17-no-host",empty){app.model.preview(emptyList())}
  shot("lib18-no-games",empty)
  shot("lib19-looking",World(listOf(Made.library(0).copy(status=HostStatus.CHECKING))))
  shot("lib20-hosts-offline",World(listOf(Made.library(0).copy(status=HostStatus.OFFLINE))))
  shot("lib21-offline-kept",World(listOf(Made.offline())))
  shot("lib22-wake",World(listOf(Made.library(),Made.second(HostStatus.OFFLINE,wake=true)))){libraryFilters=Filters(host="laptop1")}
  shot("lib23-playing",Made.playing())
  shot("lib24-hidden-shown",Made.TWO){libraryFilters=Filters(show=Show.ALL,extras=true)}
  shot("lib29-setup",Made.setup(),motion=true)
  shot("lib30-setup-reduced",Made.setup())
  shot("lib31-marks",Made.marks())
  shot("lib32-marks-end",Made.marks()){scroll()}
  // A turn keeps the place, though the Grid and the Shelf are two lists.
  shot("lib33-turn-keeps-place",Made.marks()){
   fun keys()=app.libraryGrid.layoutInfo.visibleItemsInfo.map{it.key}
   val all=app.model.titles.size
   turn(upright=true);scroll();val seen=keys();check(seen.size<all){"all $all covers fit: nothing to scroll"}
   turn(upright=false);val at=app.chosen;check(at in seen){"the Shelf shows $at, the Grid showed $seen"}
   turn(upright=true);check(keys()==seen){"the Grid moved from $seen to ${keys()}"}
   turn(upright=false);check(app.chosen==at){"the Shelf moved from $at to ${app.chosen}"}
   app.libraryRow.requestScrollToItem(0);settle();val first=app.chosen;check(first !in seen){"the Shelf did not move"}
   turn(upright=true);check(first in keys()){"the Grid does not show $first: ${keys()}"};turn(upright=false)
  }
  shot("lib25-leave",Made.TWO){app.nav.leaving=true}
  shot("lib26-leave-focus",Made.TWO,pad=true){app.nav.leaving=true}
  shot("lib27-tabs-focus",Made.TWO,pad=true){press(KeyEvent.KEYCODE_DPAD_UP,KeyEvent.KEYCODE_DPAD_UP)}
  shot("lib28-one-game",World(listOf(Made.library(1))))

  // A game's page.
  val paged=World(Made.TWO.hosts,page=Made.page())
  shot("game01-ready",paged){game()}
  shot("game02-focus",paged,pad=true){game()}
  shot("game03-about",paged){game();scroll(700f)}
  shot("game04-about-end",paged){game();scroll()}
  shot("game05-long-name",Made.TWO){game(Made.LONG)}
  shot("game06-not-installed",Made.TWO){game("Ember Keep")}
  shot("game07-downloading",Made.TWO){game("Kite")}
  shot("game08-paused",Made.TWO){game("Paper Moons")}
  shot("game09-failed",Made.TWO){game("Tiny Harbour")}
  shot("game10-uninstalling",Made.TWO){game("Velvet Static")}
  shot("game11-needs",Made.TWO){game("Salt & Smoke")}
  shot("game12-no-art",Made.TWO){game("Quartz")}
  shot("game13-offline",World(listOf(Made.offline()))){game()}
  shot("game14-playing-elsewhere",Made.playing(players=2)){game("Starfall Rally")}
  shot("game15-playing-four",Made.playing(players=4)){game("Starfall Rally")}
  shot("game16-playing-seats-focus",Made.playing(players=2),pad=true){game("Starfall Rally");press(dpad,dpad)}
  shot("game17-question",World(Made.TWO.hosts,asks=listOf(Made.saves(ar)))){app.asks.closeWindow();game()}
  shot("game18-ended-note",Made.TWO){val t=title();app.player.force("phase",Phase.Ended(t,t.copies.first(),"The host stopped answering",tone=EndTone.ERROR));game()}
  shot("game19-download-ask",Made.TWO){game("Ember Keep");tap("Download")}
  shot("game20-close-ask",Made.playing()){game("Starfall Rally");tap("Close game")}
  shot("game21-close-ask-focus",Made.playing(),pad=true){game("Starfall Rally");tap("Close game")}
  shot("game22-cloud-ask",Made.TWO){val t=title();app.player.force("phase",Phase.Ended(t,t.copies.first(),null,question=LaunchQuestion("cloud-conflict","different",listOf("cloud-use-remote","cloud-use-local","cloud-local"),CloudSide(1_790_000_000,48_000_000,true),CloudSide(1_790_100_000,51_000_000,false))));game()}
  shot("game23-variants",Made.TWO){game();app.nav.gameSheet=PhoneNav.VARIANTS}
  shot("game24-variants-focus",Made.TWO,pad=true){game();app.nav.gameSheet=PhoneNav.VARIANTS}
  shot("game25-controllers",Made.TWO){app.virtuals.save(newController(Template.PS5,"My very own controller for racing games"));game();app.nav.gameSheet=PhoneNav.CONTROLLER}
  shot("game26-gone",Made.TWO){app.go(Route.Game("nothing"))}
  shot("game27-playing-with-page",World(Made.playing(players=2).hosts,Made.playing().now,page=Made.page(1),roster=Made.playing(players=2).roster)){game("Starfall Rally")}
  // The host hears of an opened page once: not while the Library is looked through, nor for a sheet, a turn or a second look at it.
  shot("game28-opened",Made.TWO){
   app.model.frozen=false;fun told(how:String="POST")=synchronized(asked){asked.count{it.startsWith(how)&&it.endsWith("/opened")}}
   scroll(900f);check(told()==0){"the Library told ${told()}"}
   game();check(told()==1){"the page told ${told()}"}
   more();app.nav.gameSheet=null;settle();turn(upright=true);check(shows("Back")){"the page did not turn"};turn(upright=false);check(told()==1){"a sheet or a turn told ${told()}"}
   app.nav.gameSheet=PhoneNav.VARIANTS;settle();tap("Steam · studybook");settle();check(told()==2){"the other copy's host heard ${told()}"}
   check(told("DELETE")==0){"an open page was told as left"};app.back();settle();check(told("DELETE")==2){"both hosts hear the page close, heard ${told("DELETE")}"};game();check(told()==3){"opened again told ${told()}"}
   // Play closes the page too, and that is not leaving it.
   play();check(told("DELETE")==2){"Play was told as leaving, ${told("DELETE")}"}
  }
  shot("game29-square-cover",Made.shapes()){game("Square cover")}
  shot("game30-three-to-four",Made.shapes()){game("Three to four")}
  // The README's pictures, drawn when the output folder has the invented games.
  Invented.all.firstOrNull()?.let{first->
   shot("show01-library",Made.invented())
   shot("show02-game",Made.invented()){game(first.title)}
   shot("show03-library-pad",Made.invented(),pad=true)
  }
  // A picture wider than tall is no cover: the background and the logo stay.
  shot("game31-wide-cover",Made.shapes()){game("Wide cover")}
  // From a white game back and into a dark one: no frame of the second page shows the first one's picture.
  shot("game32-next-game",Made.whiteAndDark(),motion=true){
   fun light()=bitmap().let{b->var sum=0L;var n=0;for(x in b.width/2 until b.width-20 step 40)for(y in b.height/4 until b.height/2 step 40){val p=b.getPixel(x,y);sum+=(p shr 16 and 255)+(p shr 8 and 255)+(p and 255);n+=3};b.recycle();(sum/n).toInt()}
   game("White one");val first=light();app.back();settle(400,4)
   app.go(Route.Game(title("Dark 1").key));val frames=List(14){settle(17,1);light()}
   settle(1600,12);val end=light()
   check(first>end+25){"the two games look alike: $first and $end"}
   // The Library behind may still show the first game; the page itself may not, from its first frame on.
   check(frames.drop(1).all{it<(first+2*end)/3}){"white game $first, dark game $end, frames $frames"}
  }

  // More.
  shot("more01-display",paged){game();more()}
  shot("more02-display-focus",paged,pad=true){game();more();press(dpad,dpad)}
  shot("more03-choice-list",paged){game();more();tap("Internal resolution")}
  shot("more04-mods",paged){game();more("Mods")}
  shot("more05-mods-end",paged){game();more("Mods");scroll()}
  shot("more06-maintenance",paged){game();more("Maintenance")}
  shot("more07-uninstall-ask",paged){game();more("Maintenance");tap("Uninstall")}
  shot("more08-uninstall-ask-focus",paged,pad=true){game();more("Maintenance");tap("Uninstall")}
  shot("more09-maintenance-download",Made.TWO){game("Kite");more("Maintenance")}
  shot("more10-advanced",paged){game();more("Advanced")}
  shot("more11-source",paged){game();more("Madebox")}
  shot("more12-source-ask",paged){game();more("Madebox");tap("Clear the cache")}
  shot("more13-play-picture",paged){game();more("Picture")}
  shot("more14-play-stream",paged){game();more("Stream")}
  // No finger reaches this tab: it is below the screen (a fault of the page, not of the picture).
  shot("more15-play-sound",paged,pad=true){game();more();press(KeyEvent.KEYCODE_BUTTON_L1)}
  shot("more16-play-controls",paged){game();more("Controls")}
  shot("more17-text-edit",paged){game();more("Mods");tap("World seed")}
  shot("more18-no-page",World(listOf(Made.offline()))){game();more()}

  // Downloads.
  shot("down01-list",Made.TWO){app.go(Route.Downloads);settle(1600,12)}
  shot("down02-list-focus",Made.TWO,pad=true){app.go(Route.Downloads);settle(1600,12);press(right)}
  shot("down03-end",Made.TWO){app.go(Route.Downloads);settle(1600,12);scroll()}
  shot("down04-none",World(listOf(Made.library(2).copy(jobs=emptyList()))),pad=true){app.go(Route.Downloads)}
  shot("down05-setup",Made.setup()){app.go(Route.Downloads)}
  shot("down06-cancel-ask",Made.TWO){app.go(Route.Downloads);settle(1600,12);tap("Cancel")}
  shot("down07-offline",World(listOf(Made.library().copy(status=HostStatus.OFFLINE)))){app.go(Route.Downloads)}

  // Devices.
  val grouped=World(Made.TWO.hosts,group=Made.GROUP,nearby=Made.NEARBY,pads=Made.PADS)
  shot("dev01-alone",World(Made.ONE.hosts,nearby=Made.NEARBY)){app.go(Route.Devices);settle(1600,10)}
  shot("dev02-alone-nothing",Made.ONE){app.go(Route.Devices)}
  shot("dev03-group",grouped){app.go(Route.Devices)}
  shot("dev04-group-focus",grouped,pad=true){app.go(Route.Devices);settle();press(dpad)}
  shot("dev05-group-end",grouped){app.go(Route.Devices);settle();scroll()}
  shot("dev06-group-playing",World(Made.playing().hosts,Made.playing().now,roster=Made.playing().roster,group=Made.GROUP)){app.go(Route.Devices);settle(2000,16)}
  shot("dev07-menu-host",grouped){app.go(Route.Devices);settle();app.nav.hostSheet="den"}
  shot("dev08-menu-host-focus",grouped,pad=true){app.go(Route.Devices);settle();app.nav.hostSheet="den"}
  shot("dev09-menu-offline",World(listOf(Made.library(),Made.second(HostStatus.OFFLINE,wake=true)),group=Made.GROUP)){app.go(Route.Devices);settle();app.nav.hostSheet="laptop1"}
  shot("dev10-menu-tv",grouped){app.go(Route.Devices);settle();app.nav.hostSheet="tv"}
  shot("dev11-remove-ask",grouped){app.go(Route.Devices);settle();app.nav.hostSheet="tab";settle();tap("Remove from group")}
  shot("dev12-rename",grouped){app.go(Route.Devices);settle();app.nav.devicesMore=true;settle();tap("Rename this device")}
  shot("dev13-rename-group",grouped){app.go(Route.Devices);settle();app.nav.devicesMore=true;settle();tap("Rename group")}
  shot("dev14-leave-ask",grouped){app.go(Route.Devices);settle();app.nav.devicesMore=true;settle();tap("Leave group")}
  shot("dev15-leave-ask-focus",grouped,pad=true){app.go(Route.Devices);settle();app.nav.devicesMore=true;settle();tap("Leave group")}
  shot("dev16-add",grouped){app.go(Route.Devices);settle();app.nav.addOpen=true}
  shot("dev17-add-nothing",World(Made.TWO.hosts,group=Made.GROUP)){app.go(Route.Devices);settle();app.nav.addOpen=true}
  shot("dev18-asking",World(Made.TWO.hosts,group=Made.ASKING)){app.go(Route.Devices)}
  shot("dev19-refused",World(Made.ONE.hosts,group=Made.REFUSED)){app.go(Route.Devices)}
  shot("dev21-more",grouped){app.go(Route.Devices);settle();app.nav.devicesMore=true}
  shot("dev22-more-alone",Made.ONE,pad=true){app.go(Route.Devices);settle();app.nav.devicesMore=true}
  shot("dev20-removed",World(Made.ONE.hosts,group=Made.REMOVED)){app.go(Route.Devices)}

  // Joining a game as a controller.
  val joinable=World(Made.playing().hosts,Made.playing().now,roster=Made.playing().roster,group=Made.GROUP)
  shot("join01-pick",joinable){app.join("den");settle(2000,16)}
  shot("join02-pick-focus",joinable,pad=true){app.join("den");settle(2000,16);press(dpad)}
  shot("join03-nothing",Made.TWO){app.join("den");settle()}
  fun Stage.joined(){app.join("den");settle(2000,16);val vc=app.virtuals.all().first();app.joiner.start(app.model.host("den")!!,app.rosters.getValue("den"),ControllerChoice.Active.Virtual(vc),vc,HapticSettings(),1f);settle()}
  shot("join04-joined",joinable){joined()}
  shot("join05-menu",joinable){joined();activity.onBackPressedDispatcher.onBackPressed()}
  shot("join06-leave-ask",joinable){joined();activity.onBackPressedDispatcher.onBackPressed();settle();tap("Leave")}

  // Controllers.
  val mine=newController(Template.PS5,"Racing with a wheel layout that has a long name")
  shot("pad01-list",Made.ONE){app.virtuals.save(mine);app.go(Route.Devices)}
  shot("pad02-list-focus",Made.ONE,pad=true){app.go(Route.Devices);settle();press(right)}
  shot("pad03-actions-own",Made.ONE){app.virtuals.save(mine);app.go(Route.Devices);settle();app.nav.controllerSheet=mine.id}
  shot("pad04-actions-ready",Made.ONE,pad=true){app.go(Route.Devices);settle();app.nav.controllerSheet=app.virtuals.all().first().id}
  shot("pad05-new",Made.ONE){app.go(Route.Devices);settle();app.nav.newOpen=true}
  shot("pad06-name",Made.ONE){app.go(Route.Devices);settle();app.nav.newOpen=true;settle();tap("PlayStation 5")}
  shot("pad07-rename",Made.ONE){app.virtuals.save(mine);app.go(Route.Devices);settle();app.nav.controllerSheet=mine.id;settle();tap("Rename")}
  shot("pad08-delete-ask",Made.ONE){app.virtuals.save(mine);app.go(Route.Devices);settle();app.nav.controllerSheet=mine.id;settle();tap("Delete")}
  shot("pad09-delete-ask-focus",Made.ONE,pad=true){app.virtuals.save(mine);app.go(Route.Devices);settle();app.nav.controllerSheet=mine.id;settle();tap("Delete")}
  shot("pad10-test",Made.ONE){app.go(Route.PadTest(99,"A wireless controller"))}
  shot("pad11-test-focus",Made.ONE,pad=true){app.go(Route.PadTest(99,"A wireless controller"));settle();press(dpad)}
  shot("pad12-editor",Made.ONE){app.virtuals.save(mine);app.go(Route.Editor(mine.id))}
  shot("pad13-editor-focus",Made.ONE,pad=true){app.virtuals.save(mine);app.go(Route.Editor(mine.id))}
  shot("pad14-editor-sheet",Made.ONE,pad=true){app.virtuals.save(mine);app.go(Route.Editor(mine.id));settle();press(a)}
  shot("pad15-editor-add",Made.ONE,pad=true){app.virtuals.save(mine);app.go(Route.Editor(mine.id));settle();press(KeyEvent.KEYCODE_BUTTON_X)}
  shot("pad16-editor-test",Made.ONE){app.virtuals.save(mine);app.go(Route.Editor(mine.id));settle();tap("Test")}
  shot("pad17-editor-unsaved",Made.ONE,pad=true){app.virtuals.save(mine);app.go(Route.Editor(mine.id));settle();press(KeyEvent.KEYCODE_BUTTON_X);tap("+ Button");press(KeyEvent.KEYCODE_BUTTON_B,KeyEvent.KEYCODE_BUTTON_B)}
  shot("pad18-editor-gone",Made.ONE){app.go(Route.Editor("nothing"))}

  // Settings.
  val ext=World(Made.TWO.hosts,extensions=Made.EXTENSIONS,page=Made.page())
  for((i,c) in listOf("app","picture","streaming","input","stats","about").withIndex()){
   shot("set0${i+1}-$c",ext){settings(c)}
   shot("set0${i+1}-$c-end",ext){settings(c);scroll()}
  }
  // The update button under the version: before a check, after one that found nothing, with a newer version and while it downloads.
  for((n,state) in listOf("check" to null,"none" to "Up to date","found" to null,"loading" to "Downloading 42%").withIndex())
   shot("set20-update${n+1}-${state.first}",ext,pad=true){updates(if(n>1)"0.60.0" else null,state.second,working=n==3);settings("about");rest()}
  // The same newer version in the notice, on the Downloads tab and on top of Downloads, there also with no job.
  for((n,state) in listOf("ready" to null,"loading" to "Downloading 42%","confirm" to "Confirm installation","failed" to "Update failed").withIndex()){
   fun Stage.found(){updates("0.60.0",state.second,working=n in 1..2,percent=42,session=if(n==2)1 else null);app.go(Route.Downloads);rest()}
   shot("upd0${n+1}-${state.first}",Made.TWO,pad=n==0){found()}
   shot("upd1${n+1}-empty-${state.first}",World(listOf(Made.library(2).copy(jobs=emptyList())))){found()}
  }
  shot("upd07-notice",Made.TWO){updates("0.60.0",null,working=false);app.tellUpdate("0.60.0");rest()}
  shot("upd08-badge",Made.TWO){updates("0.60.0",null,working=false);rest()}
  shot("upd09-list",Made.TWO){updates("0.60.0",null,working=false);app.tellUpdate("0.60.0");app.asks.openList();rest()}
  // The button goes as the update runs and comes back as it stops; a controller's focus stays on the card.
  shot("upd10-focus",Made.TWO,pad=true){
   updates("0.60.0",null,working=false);app.go(Route.Downloads);rest()
   app.updates!!.force("working",true);app.updates!!.force("status","Downloading 42%");rest()
   app.updates!!.force("working",false);app.updates!!.force("status","Update failed");rest()
  }
  shot("set07-focus",ext,pad=true){settings("picture");rest();press(dpad)}
  // With motion on, a sheet's page is frosted.
  shot("look01-panel",paged,pad=true,motion=true){game();more();rest()}
  shot("look02-notices",World(Made.ONE.hosts,asks=listOf(Made.usb(ar),Made.three()),events=Made.EVENTS),pad=true,motion=true){app.asks.openList();rest()}
  shot("look04-library",Made.TWO,pad=true,motion=true){rest()}
  shot("look06-game",Made.TWO,pad=true,motion=true){game();rest()}
  shot("look07-settings",ext,pad=true,motion=true){settings("picture");rest()}
  shot("look08-window",grouped,pad=true,motion=true){app.go(Route.Devices);settle();app.nav.devicesMore=true;settle();tap("Leave group");rest()}
  shot("look09-devices",grouped,pad=true,motion=true){app.go(Route.Devices);settle();rest();press(KeyEvent.KEYCODE_DPAD_DOWN,KeyEvent.KEYCODE_DPAD_DOWN);rest()}
  shot("look03-filter",Made.TWO,motion=true){app.filterOpen=true;rest()}
  shot("set16-categories",ext){app.go(Route.Settings)}
  shot("set18-categories-focus",ext,pad=true){app.nav.settingsCat="stats";app.go(Route.Settings);settle(1600,12)}
  // From the list into a category and back; a turn keeps the list a list and a category open.
  shot("set19-turned",ext){
   val nav=app.nav;val up="-port" in size
   app.go(Route.Settings);settle();turn(!up);check(!nav.settingsOpen&&shows("The performance bar")){"the turn left the list"};turn(up)
   tap("Stats");check(nav.settingsOpen&&nav.settingsCat=="stats"&&!shows("Version and licenses")){"Stats did not open"}
   turn(!up);check(nav.settingsOpen&&nav.settingsCat=="stats"&&!shows("Version and licenses")){"the turn closed Stats"};turn(up)
   app.back();settle();check(!nav.settingsOpen&&shows("Version and licenses")){"Back did not bring the list"}
  }
  // Upright a swipe goes on to the next category, and Back to the list; sideways there is nothing to swipe.
  if("-port" in size)shot("set17-swiped",ext){settings("picture");swipeOn();check(app.nav.settingsCat=="streaming"){"a swipe opened ${app.nav.settingsCat}"}
   app.back();settle();check(!app.nav.settingsOpen&&app.nav.top==Route.Settings){"Back did not bring the list"};tap("Stats");check(app.nav.settingsCat=="stats"&&app.nav.settingsOpen)
   tap("Streaming");check(app.nav.settingsCat=="streaming"){"a tap on the icon opened ${app.nav.settingsCat}"}}
  shot("set14-tab-focus",ext,pad=true){settings("picture");press(KeyEvent.KEYCODE_DPAD_UP,KeyEvent.KEYCODE_DPAD_UP)}
  // Keys follow the drawing: towards the reading direction's end a switch goes on and a choice to its next.
  shot("set15-switch-by-key",ext,pad=true){settings("stats");rest();val was=app.settings.stats;press(if(ar)KeyEvent.KEYCODE_DPAD_LEFT else right);check(app.settings.stats&&!was){"the switch did not go on"};press(if(ar)right else KeyEvent.KEYCODE_DPAD_LEFT);check(!app.settings.stats){"the switch did not go off"}}
  shot("set08-list",ext){settings("picture");tap("Resolution")}
  shot("set09-list-focus",ext,pad=true){settings("picture");rest();press(a)}
  shot("set10-extensions",ext){settings("extensions")}
  shot("set11-extensions-none",Made.TWO){settings("extensions")}
  shot("set12-extension-page",ext){settings("extensions");tap("Madebox")}
  shot("set13-extensions-no-host",World(listOf(Made.offline()))){settings("extensions")}

  // Questions and notifications.
  shot("ask01-window",World(Made.ONE.hosts,asks=listOf(Made.saves(ar)))){app.asks.openWindow(app.asks.open.first())}
  shot("ask02-window-focus",World(Made.ONE.hosts,asks=listOf(Made.saves(ar))),pad=true){app.asks.openWindow(app.asks.open.first())}
  shot("ask03-window-long",World(Made.ONE.hosts,asks=listOf(Made.long()))){app.asks.openWindow(app.asks.open.first())}
  shot("ask04-window-fill-in",World(Made.ONE.hosts,asks=listOf(Made.fillIn()))){app.asks.openWindow(app.asks.open.first())}
  shot("ask05-window-three",World(Made.ONE.hosts,asks=listOf(Made.three()))){app.asks.openWindow(app.asks.open.first())}
  // An answer on its way: this host never confirms it.
  shot("ask06-window-sending",World(Made.ONE.hosts,asks=listOf(Made.saves(ar))),pad=true){val q=app.asks.open.first();app.asks.openWindow(q);settle();sending(q)}
  shot("ask07-list",World(Made.ONE.hosts,asks=listOf(Made.usb(ar),Made.saves(ar),Made.three()),events=Made.EVENTS)){app.asks.openList()}
  shot("ask08-list-end",World(Made.ONE.hosts,asks=listOf(Made.usb(ar),Made.saves(ar)),events=Made.EVENTS)){app.asks.openList();settle();scroll()}
  shot("ask09-list-focus",World(Made.ONE.hosts,asks=listOf(Made.usb(ar)),events=Made.EVENTS),pad=true){press(KeyEvent.KEYCODE_BUTTON_SELECT);press(dpad)}
  shot("ask10-list-empty",Made.ONE){app.asks.openList()}
  shot("ask11-list-sending",World(Made.ONE.hosts,asks=listOf(Made.usb(ar))),pad=true){press(KeyEvent.KEYCODE_BUTTON_SELECT);sending(app.asks.open.first())}
  shot("ask12-join-toast",World(Made.ONE.hosts,group=Made.JOINING))
  shot("ask13-join-numbers",World(Made.ONE.hosts,group=Made.JOINING)){app.asks.openNumbers()}
  shot("ask14-join-numbers-focus",World(Made.ONE.hosts,group=Made.INVITED),pad=true){app.asks.openNumbers()}

  // Playing.
  shot("play01-starting",Made.TWO){play({Phase.Starting(it,it.copies.first(),"Preparing the game",LaunchSteps("preparing",listOf("checking","starting_steam","signing_in","syncing_saves","starting_game"),"signing_in"))})}
  shot("play02-starting-plain",Made.TWO){play({Phase.Starting(it,it.copies.first(),"Connecting")})}
  shot("play03-take-over",Made.TWO){play({Phase.Asking(it,it.copies.first(),"game-on-other-screen","Starfall Rally","Living room","g","d",viewers=true)})}
  shot("play04-close-first",Made.TWO,pad=true){play({Phase.Asking(it,it.copies.first(),"game-waiting","Hollow Pines","studybook","g","d")})}
  shot("play05-launcher",Made.TWO){play({Phase.LauncherNeeded(it,it.copies.first(),LauncherNeeded("madebox","Madebox","https://example.invalid/",true))})}
  shot("play06-controller",Made.TWO){play()}
  shot("play07-bar",Made.TWO,settings={it.changeStats(true)}){play(screen=OnScreen.OFF)}
  shot("play08-bar-controller",Made.TWO,settings={it.changeStats(true)}){play()}
  shot("play09-reconnecting",Made.TWO){play();app.player.force("reconnecting",true)}
  shot("play10-resolution-ask",Made.TWO){play();app.player.force("questionShown",ResolutionStatus("fixed",3840 to 2160,2560 to 1440,true))}
  shot("play11-panel",Made.TWO){play();app.player.openPanel()}
  shot("play12-panel-focus",Made.TWO,pad=true){play();app.player.openPanel(byPad=true);settle();press(dpad,dpad)}
  shot("play13-panel-end",Made.TWO){play();app.player.openPanel();settle();scroll()}
  for((i,t) in listOf("Picture","Stream","Sound","Info","Leave").withIndex())shot("play1${4+i}-panel-${t.lowercase()}",Made.TWO){play();app.player.openPanel();settle();tap(t);check(app.player.menu){"the panel closed"}}
  shot("play19-panel-list",Made.TWO){play();app.player.openPanel();settle();tap("On-screen controller")}
  shot("play20-panel-controllers",Made.TWO){play();app.player.openPanel();settle();tap("Controller")}
  shot("play21-panel-close-ask",Made.TWO,pad=true){play();app.player.openPanel(byPad=true);settle();tap("Leave");tap("Close game")}

  moves()
  File(dir,"faults.txt").apply{parentFile!!.mkdirs();writeText(faults.joinToString("\n"))}
  File(dir,"failed.txt").writeText(failed.joinToString("\n"))
  assertTrue("not drawn: ${failed.size}\n${failed.joinToString("\n")}",failed.size<40)
 }
 /** Marks [q] as sent and not answered, as the moment after a press is. */
 private fun Stage.sending(q:HostAsk){
  @Suppress("UNCHECKED_CAST") (AskCenter::class.java.getDeclaredField("sending").apply{isAccessible=true}.get(app.asks) as MutableMap<String,Boolean>)[q.key]=true
 }

 /** The app's own moves, as rows of frames: start, quarter, half, three quarters, end; then turned back halfway. */
 private fun moves(){
  if(only!=null||some!=null)return
  move("move01-page",Made.TWO,120){app.go(Route.Game(title().key))}
  move("move02-back",Made.TWO,120,before={game()}){app.back()}
  move("move03-tab",Made.TWO,120){app.go(Route.Devices)}
  move("move04-filter-open",Made.TWO,260){app.filterOpen=true}
  move("move05-filter-close",Made.TWO,260,before={app.filterOpen=true}){app.filterOpen=false}
  move("move06-list-open",Made.TWO,220,before={app.filterOpen=true}){tap("Sort by",0)}
  move("move07-dialog-open",Made.TWO,220){app.nav.leaving=true}
  move("move08-more-open",Made.TWO,260,before={game()}){app.nav.gameSheet=PhoneNav.PANEL}
  move("move09-notifications",World(Made.ONE.hosts,events=Made.EVENTS),260){app.asks.openList()}
  move("move10-focus",Made.TWO,220,pad=true){press(right,settle=0)}
  move("move11-shelf",Made.TWO,400,pad=true){press(right,settle=0)}
  move("move12-panel-open",Made.TWO,220,before={play()}){app.player.openPanel()}
  move("move13-panel-close",Made.TWO,120,before={play();app.player.openPanel()}){app.player.closeMenu()}
  move("move14-panel-turned",Made.TWO,220,before={play()},turn={app.player.closeMenu()}){app.player.openPanel()}
  move("move15-cover-to-game",Made.TWO,260,before={play({Phase.Starting(it,it.copies.first(),"Connecting")})}){val t=title("Starfall Rally");app.player.force("phase",Phase.Playing(t,t.copies.first()))}
  move("move16-toast",World(Made.ONE.hosts),260){app.asks.force("toast",AskToast.Join(JoinAsk("r","denlaptop wants to join","denlaptop")))}
 }
 private fun move(name:String,world:World,ms:Int,pad:Boolean=false,before:Stage.()->Unit={},turn:(Stage.()->Unit)?=null,act:Stage.()->Unit){
  var stage:Stage?=null
  try{
   stage=Stage.open(world,size,language,pad,motion=true)
   stage.before();settle()
   val frames=mutableListOf(stage.bitmap())
   stage.act()
   val steps=if(turn==null)4 else 6
   for(i in 1..steps){if(i==3)turn?.invoke(stage);settle(ms/4L,1);frames+=stage.bitmap()}
   settle();frames+=stage.bitmap()
   val w=frames[0].width/2;val h=frames[0].height/2
   val sheet=Bitmap.createBitmap(w*2+8,(h+8)*((frames.size+1)/2),Bitmap.Config.ARGB_8888);val c=Canvas(sheet);c.drawColor(-1)
   frames.forEachIndexed{i,f->c.drawBitmap(f,null,android.graphics.Rect((i%2)*(w+8),(i/2)*(h+8),(i%2)*(w+8)+w,(i/2)*(h+8)+h),android.graphics.Paint(android.graphics.Paint.FILTER_BITMAP_FLAG));f.recycle()}
   sheet.save(File(dir,"$name.png"))
  }catch(e:Throwable){failed+="$name: ${e.toString().take(500)}"}
  finally{runCatching{stage?.close()}.onFailure{faults+="$name: closing it threw $it"}}
 }
}

class ScreenShotsEn:ScreenShots("en","w800dp-h360dp-xhdpi")
class ScreenShotsAr:ScreenShots("ar","w800dp-h360dp-xhdpi","ar")
class ScreenShotsSmall:ScreenShots("small","w640dp-h320dp-xhdpi")
class ScreenShotsLarge:ScreenShots("large","w932dp-h430dp-xhdpi",only=setOf("lib01","lib04","lib09","lib10","game01","game03","more01","dev03","dev07","pad01","pad12","set02","ask01","ask07","play06","play11"))
class ScreenShotsTablet:ScreenShots("tablet","w800dp-h1280dp-port-mdpi",only=setOf("lib01","lib09","lib10","game01","game03","more01","dev03","pad01","pad12","set02","ask01","ask07","play06","play11"))

/** The pages that have their upright layout; the others join as they get it. */
private val UPRIGHT=(listOf("lib","dev","down","game","more","set","upd").flatMap{p->(1..32).map{"$p%02d".format(it)}}+(1..14).map{"ask%02d".format(it)}+(1..3).map{"join%02d".format(it)}+(1..11).map{"pad%02d".format(it)}+listOf("look02","look08","lib31","show01","show02")).toSet()
class ScreenShotsUpEn:ScreenShots("up-en","w390dp-h844dp-port-xhdpi",only=UPRIGHT)
class ScreenShotsUpAr:ScreenShots("up-ar","w390dp-h844dp-port-xhdpi","ar",only=UPRIGHT)
class ScreenShotsUpSmall:ScreenShots("up-small","w320dp-h568dp-port-xhdpi",only=UPRIGHT)
