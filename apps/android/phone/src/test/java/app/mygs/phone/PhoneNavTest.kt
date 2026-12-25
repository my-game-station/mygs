package app.mygs.phone

import org.junit.Assert.*
import org.junit.Test
import app.mygs.core.library.Filters
import app.mygs.core.library.libraryFilters
import app.mygs.ui.MygsColors

class PhoneNavTest {
 /** With touch a question's main answer is filled, with a controller the selected one; a dangerous one is red words until it is selected. */
 @Test fun a_question_fills_one_answer() {
  val filled=MygsColors.Accent to MygsColors.OnAccent;val rest=MygsColors.Raised to MygsColors.Foreground;val warning=MygsColors.Raised to MygsColors.Danger
  assertEquals(listOf(filled,rest,warning),listOf(Answer.MAIN,Answer.PLAIN,Answer.DANGER).map{answerLook(it,focused=false,touch=true)})
  assertEquals(listOf(rest,rest,warning),listOf(Answer.MAIN,Answer.PLAIN,Answer.DANGER).map{answerLook(it,focused=false,touch=false)})
  assertEquals(listOf(filled,filled,MygsColors.DangerFill to MygsColors.Foreground),listOf(Answer.MAIN,Answer.PLAIN,Answer.DANGER).map{answerLook(it,focused=true,touch=false)})
  assertEquals(MygsColors.Raised to MygsColors.Muted,answerLook(Answer.OFF,focused=true,touch=false))
 }

 @Test fun an_ended_stream_returns_to_its_game_page() {
  val nav=PhoneNav()
  nav.go(Route.Game("g1"));nav.go(Route.Playing)
  nav.leftPlay("g1");assertEquals(listOf(Route.Library,Route.Game("g1")),nav.stack)
  // Played from the Library: the game page opens above it.
  nav.go(Route.Library);nav.go(Route.Playing)
  nav.leftPlay("g2");assertEquals(listOf(Route.Library,Route.Game("g2")),nav.stack)
  // The layout editor opened from the panel stays on top with its unsaved edits; Back from it lands on the game page.
  nav.go(Route.Library);nav.go(Route.Game("g3"));nav.go(Route.Playing);nav.go(Route.Editor("vc"))
  nav.leftPlay("g3");assertEquals(listOf(Route.Library,Route.Game("g3"),Route.Editor("vc")),nav.stack)
  // A start that failed before the play screen: the game page opens over the Library.
  nav.go(Route.Library);nav.leftPlay("g4");assertEquals(listOf(Route.Library,Route.Game("g4")),nav.stack)
  nav.leftPlay("g4");assertEquals(listOf(Route.Library,Route.Game("g4")),nav.stack)
 }

 /** The loading page lies already, not only the picture; what it returns to turns with the phone again. */
 @Test fun the_app_lies_from_play_until_the_game_is_left() {
  val nav=PhoneNav();nav.go(Route.Game("g"));assertFalse(lies(nav.top,false))
  nav.go(Route.Playing);assertTrue(lies(nav.top,false))
  nav.leftPlay("g");assertFalse(lies(nav.top,false))
  assertFalse("picking a controller",lies(Route.Join("h"),false));assertTrue(lies(Route.Join("h"),true));assertTrue(lies(Route.Editor("v"),false))
 }

 @Test fun back_from_a_tab_returns_to_library() {
  val nav=PhoneNav()
  nav.go(Route.Devices)
  assertTrue(nav.back())
  assertEquals(Route.Library,nav.top)
  nav.go(Route.Devices);nav.go(Route.Editor("vc1"))
  assertTrue(nav.back());assertEquals(Route.Devices,nav.top)
  assertTrue(nav.back());assertEquals(Route.Library,nav.top)
  assertFalse(nav.leaving)
 }

 @Test fun the_editor_keeps_back_while_it_has_something_open() {
  val nav=PhoneNav()
  nav.go(Route.Devices);nav.go(Route.Editor("vc1"))
  var open=true
  nav.editorBack={if(open){open=false;true} else false}
  assertTrue(nav.back());assertEquals(Route.Editor("vc1"),nav.top)
  assertTrue(nav.back());assertEquals(Route.Devices,nav.top)
 }

 @Test fun back_from_library_asks_to_leave() {
  val nav=PhoneNav()
  assertFalse(nav.back())
  assertTrue(nav.leaving)
  // Back again closes the question and stays.
  assertTrue(nav.back())
  assertFalse(nav.leaving)
  assertEquals(Route.Library,nav.top)
 }

 @Test fun shoulder_buttons_move_along_the_tabs_and_stop_at_the_ends() {
  val nav=PhoneNav()
  // As on the PC; the app opens on Library, the second tab.
  assertEquals(listOf(Route.Settings,Route.Library,Route.Downloads,Route.Devices),TABS)
  assertTrue(nav.shift(-1));assertEquals(Route.Settings,nav.top)
  assertFalse(nav.shift(-1))
  assertTrue(nav.shift(1));assertEquals(Route.Library,nav.top)
  assertTrue(nav.shift(1));assertEquals(Route.Downloads,nav.top)
  assertTrue(nav.shift(1));assertEquals(Route.Devices,nav.top)
  assertFalse(nav.shift(1))
  nav.go(Route.Game("t"))
  assertFalse("not on a tab",nav.shift(-1))
  assertEquals(Route.Game("t"),nav.top)
 }
 @Test fun search_stays_for_a_game_page_and_clears_on_another_tab() {
  val nav=PhoneNav()
  nav.searching=true;nav.query="hades"
  nav.go(Route.Game("h:1"));assertTrue(nav.back())
  assertEquals("hades",nav.query);assertTrue(nav.searching)
  nav.go(Route.Devices);nav.back()
  assertEquals("",nav.query);assertFalse(nav.searching)
 }

 @Test fun back_closes_an_open_search_before_asking_to_leave() {
  val nav=PhoneNav()
  nav.searching=true;nav.query="hades"
  assertTrue(nav.back());assertFalse(nav.searching);assertEquals("",nav.query);assertFalse(nav.leaving)
  assertFalse(nav.back());assertTrue(nav.leaving)
 }

 @Test fun back_closes_filter_and_sort_first() {
  val nav=PhoneNav()
  nav.filterOpen=true
  var list:Boolean?=null
  nav.menuClose={focus->list=focus}
  // An open choice list closes first (its hook cleared, so the next Back reaches the sheet), then the sheet.
  assertTrue(nav.back())
  assertEquals(true,list);assertNull(nav.menuClose);assertTrue(nav.filterOpen)
  assertTrue(nav.back())
  assertFalse(nav.filterOpen);assertFalse(nav.leaving)
 }
 @Test fun back_in_the_editor_closes_an_open_list_before_the_editor_hook() {
  val nav=PhoneNav()
  nav.go(Route.Editor("vc"))
  var hooked=0
  nav.editorBack={hooked++;true}
  nav.menuClose={}
  assertTrue(nav.back());assertEquals(0,hooked)
  assertTrue(nav.back());assertEquals(1,hooked)
 }
 @Test fun the_grid_gives_focus_back_to_the_last_opened_game_while_it_is_shown() {
  val nav=PhoneNav()
  assertEquals("a",focusKey(listOf("a","b"),nav.lastOpened))
  nav.go(Route.Game("b"));nav.back()
  assertEquals("b",nav.lastOpened)
  assertEquals("b",focusKey(listOf("a","b"),nav.lastOpened))
  // Filtered away: the first tile.
  assertEquals("a",focusKey(listOf("a","c"),nav.lastOpened))
  assertNull(focusKey(emptyList(),nav.lastOpened))
 }
 @Test fun back_closes_the_game_panels_list_then_the_sheet_then_the_page() {
  val nav=PhoneNav()
  nav.go(Route.Game("t"));nav.gameSheet=PhoneNav.PANEL;nav.menuClose={}
  assertTrue(nav.back());assertNull(nav.menuClose);assertEquals(PhoneNav.PANEL,nav.gameSheet)
  assertTrue(nav.back());assertNull(nav.gameSheet);assertEquals(Route.Game("t"),nav.top)
  assertTrue(nav.back());assertEquals(Route.Library,nav.top)
  // Leaving a page with a sheet open does not carry it to the next page.
  nav.go(Route.Game("t"));nav.gameSheet=PhoneNav.VARIANTS
  nav.go(Route.Devices);assertNull(nav.gameSheet)
 }
 @Test fun back_on_devices_closes_a_join_dialog_then_the_member_sheet() {
  val nav=PhoneNav()
  nav.go(Route.Devices)
  var steps=1
  nav.devicesBack={if(steps>0){steps--;true}else false}
  nav.hostSheet="h"
  assertTrue(nav.back());assertEquals(0,steps);assertEquals("h",nav.hostSheet)
  assertTrue(nav.back());assertNull(nav.hostSheet);assertEquals(Route.Devices,nav.top)
  assertTrue(nav.back());assertEquals(Route.Library,nav.top)
  // Another tab does not carry a sheet along.
  nav.go(Route.Devices);nav.hostSheet="h";nav.go(Route.Settings);assertNull(nav.hostSheet)
 }
 /** The tab opens on the categories, sideways as upright; Back goes from a category to them, then leaves. */
 @Test fun settings_opens_on_its_categories_and_back_returns_to_them() {
  val nav=PhoneNav();nav.go(Route.Settings);assertFalse(nav.settingsOpen)
  nav.settingsCat="stats";nav.settingsOpen=true
  // An open list, an extension's page and an Advanced page close before the category does.
  var inner=true;nav.settingsBack={inner.also{inner=false}}
  assertTrue(nav.back());assertTrue(nav.settingsOpen)
  assertTrue(nav.back());assertFalse(nav.settingsOpen);assertEquals(Route.Settings,nav.top)
  // The one last opened is remembered for a controller.
  assertEquals("stats",nav.settingsCat)
  assertTrue(nav.back());assertEquals(Route.Library,nav.top)
  // Left with a category open, the tab begins with the categories again.
  nav.go(Route.Settings);nav.settingsOpen=true;nav.go(Route.Devices);nav.go(Route.Settings);assertFalse(nav.settingsOpen)
 }

 @Test fun back_on_settings_closes_a_list_then_the_extension_page_then_the_tab() {
  val nav=PhoneNav()
  nav.go(Route.Settings);nav.settingsCat="extensions"
  var extension=true
  nav.settingsBack={if(extension){extension=false;true}else false}
  var list:Boolean?=null
  nav.menuClose={focus->list=focus;nav.menuClose=null}
  assertTrue(nav.back());assertEquals(true,list);assertTrue(extension)
  assertTrue(nav.back());assertFalse(extension);assertEquals(Route.Settings,nav.top)
  assertTrue(nav.back());assertEquals(Route.Library,nav.top)
  // The open category stays; a list does not follow to another tab.
  assertEquals("extensions",nav.settingsCat)
  list=null;nav.go(Route.Settings);nav.menuClose={focus->list=focus;nav.menuClose=null};nav.go(Route.Devices);assertEquals(false,list)
 }
 @Test fun controllers_sheets_close_before_the_tab_and_a_test_page_returns_to_it() {
  val nav=PhoneNav()
  nav.go(Route.Devices);nav.controllerSheet="vc";nav.newOpen=true
  assertTrue(nav.back());assertFalse(nav.newOpen);assertEquals("vc",nav.controllerSheet)
  assertTrue(nav.back());assertNull(nav.controllerSheet);assertEquals(Route.Devices,nav.top)
  nav.go(Route.PadTest(7,"Pad"));assertTrue(nav.back());assertEquals(Route.Devices,nav.top)
  nav.controllerSheet="vc";nav.go(Route.Editor("vc"));assertNull(nav.controllerSheet)
 }
 /** No button shows a device's Browse games, so Back and another tab end it; a game page and its Back keep it. */
 @Test fun a_devices_games_give_way_to_all_games_again() {
  fun browse(nav:PhoneNav){libraryFilters=Filters(source="epic",host="pc");nav.go(Route.Library)}
  try{
   val nav=PhoneNav();nav.go(Route.Devices);browse(nav)
   nav.go(Route.Game("g"));assertTrue(nav.back());assertEquals("pc",libraryFilters.host)
   assertTrue(nav.back());assertEquals(Filters(source="epic"),libraryFilters);assertFalse(nav.leaving)
   assertFalse(nav.back());assertTrue(nav.leaving)
   browse(nav);nav.go(Route.Settings);assertEquals("",libraryFilters.host)
  }finally{libraryFilters=Filters()}
 }
 @Test fun the_tabs_sit_centred_unless_the_tools_need_the_room() {
  assertEquals(300,tabsX(1000,400,60,900))
  // A wide search pushes them left, never over the logo.
  assertEquals(200,tabsX(1000,400,60,600))
  assertEquals(60,tabsX(1000,400,60,300))
 }
}
