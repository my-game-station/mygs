package app.mygs.receiver.tv

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlinx.coroutines.launch
import app.mygs.ui.LIFT_GLOW_BLUR
import app.mygs.ui.LIFT_GLOW_SPREAD
import app.mygs.receiver.BuildConfig

class ShelfMorphTest {
 @Test fun stageIsFlatOutsideItsWindow(){
  assertEquals(0f,shelfStage(0.2f,0.5f,1f),0f)
  assertEquals(1f,shelfStage(0.8f,0f,0.7f),0f)
  assertEquals(0f,shelfStage(0f,0f,0.7f),1e-4f)
  assertEquals(1f,shelfStage(1f,0.5f,1f),1e-4f)
 }

 /** The details are laid out open, while moving, or composed ahead at rest; not while focus only passes the covers. */
 @Test fun detailsAreLaidOutAheadOnlyOnceReady(){
  assertTrue(detailsLaidOut(expanded=true,ready=false))
  assertTrue(detailsLaidOut(expanded=false,ready=true))
  assertEquals(false,detailsLaidOut(expanded=false,ready=false))
  assertTrue(DETAILS_AHEAD_MS>0)
 }

 @Test fun stageRisesThroughItsWindow(){
  val a=shelfStage(0.6f,0.5f,1f);val b=shelfStage(0.8f,0.5f,1f)
  assertTrue(a>0f&&a<b&&b<1f)
 }

 /** Going back reads the same values in the opposite order: the reverse is the same path. */
 @Test fun stageDependsOnlyOnProgress()=assertEquals(shelfStage(0.35f,0.1f,0.7f),shelfStage(0.35f,0.1f,0.7f),0f)

 @Test fun coverIsTheGamePagesOnATallScreen()=assertEquals(GAME_COVER,shelfCoverWidth(720.dp))

 @Test fun coverLeavesAThirdForTheDetailsOnTheTv(){
  // The Shelf of a 1080p TV: 540 dp less the safe margin and the tab bar.
  val w=shelfCoverWidth(468.dp)
  assertTrue(w<GAME_COVER)
  assertTrue(w*1.5f+SHELF_PAGE_TOP<=312.dp+0.01.dp)
 }

 @Test fun coverNeverSmallerThanTheShelfs()=assertEquals(SHELF_COVER,shelfCoverWidth(100.dp))

 @Test fun morphTakesThePageMotionOrAShortFade(){
  assertEquals(Motion.DRILL,shelfMorphMs(0f,1f,false))
  assertEquals(Motion.DRILL,shelfMorphMs(1f,0f,false))
  assertEquals(Motion.MICRO,shelfMorphMs(0f,1f,true))
  // Turned back halfway: half the time, so the reverse runs at the same pace.
  assertEquals(Motion.DRILL/2,shelfMorphMs(0.5f,0f,false))
 }

 /** The Shelf of a 1080p TV (468 dp): the facts footer's bottom SHELF_REST_BOTTOM above the edge when what is under it fits. */
 @Test fun restPutsTheFactsAtTheBottom()=assertEquals(468.dp-SHELF_REST_BOTTOM,SHELF_PAGE_TOP+shelfRestDown(468.dp,200.dp,200.dp)+200.dp)

 /**
  * MyGS Launcher on the 540 dp TV: Home under the bar moved up (BAR_TOP_CUT). With the tallest logo or a short one the
  * facts line ends on the same line, so the buttons and tags above it do too: the floor is never what holds the info.
  */
 @Test fun restAnchorsTheInfoFromTheBottomOnTheTv(){
  if(!BuildConfig.LAUNCHER)return
  val area=540.dp-(Tv.SafeY-BAR_TOP_CUT)-BAR_H
  // Logo, its gap, tags (a 28 dp chip), the gap, the 44 dp buttons, the gap, a 22 dp facts line.
  for(logo in listOf(0.dp,40.dp,SHELF_LOGO)){
   val facts=logo+SHELF_LOGO_GAP+28.dp+SHELF_HEAD_GAP+44.dp+SHELF_HEAD_GAP+22.dp
   val down=shelfRestDown(area,facts,facts)
   assertTrue(down>SHELF_REST_FLOOR)
   assertEquals((area-SHELF_REST_BOTTOM).value,(SHELF_PAGE_TOP+down+facts).value,1e-3f)
  }
  // The bottom margin is less than MyGS TV's: the info sits lower.
  assertTrue(SHELF_REST_BOTTOM<SHELF_BOTTOM)
 }

 /** The status cards: why it does not play first (a warning), then the wake line, then the last press's note. */
 @Test fun statusCardsInOrderWithTheirLevels(){
  assertEquals(emptyList<ShelfNote>(),shelfStatuses("",null,null,null))
  assertEquals(listOf(ShelfNote("Needs prerequisites",NoticeLevel.WARNING),ShelfNote("Waking",NoticeLevel.INFO),ShelfNote("Crashed",NoticeLevel.ERROR)),
   shelfStatuses("Needs prerequisites","Waking","Crashed","Crashed"))
  assertEquals(listOf(ShelfNote("Closing",NoticeLevel.INFO)),shelfStatuses("",null,"Closing","Crashed"))
  assertEquals(Tv.Warn,statusInk(NoticeLevel.WARNING));assertEquals(Tv.Danger,statusInk(NoticeLevel.ERROR));assertEquals(Tv.Muted,statusInk(NoticeLevel.INFO))
 }

 @Test fun statusUsesOnlyTheWidthBesideTheButtons(){
  assertEquals(326,shelfStatusSideWidth(900,550,24,240))
  assertEquals(240,shelfStatusSideWidth(900,636,24,240))
 }

 @Test fun statusGoesAboveWhenTheButtonsLeaveTooLittleWidth(){
  assertNull(shelfStatusSideWidth(900,637,24,240))
  assertNull(shelfStatusSideWidth(900,900,24,240))
 }

 /** What is under the footer moves nothing while it fits above the edge: the buttons and the footer stay put. */
 @Test fun restKeepsTheFooterWhileWhatIsUnderItFits()=assertEquals(shelfRestDown(468.dp,200.dp,200.dp),shelfRestDown(468.dp,200.dp,205.dp))

 @Test fun restLiftsTheInfoWhenANoteUnderTheFactsWouldBeClipped()=
  assertEquals(468.dp-SHELF_PAGE_TOP-218.dp-8.dp,shelfRestDown(468.dp,200.dp,218.dp))

 @Test fun restNeverRisesOverTheRow(){
  // Wrapped buttons and a long note: the info's top stays under the row of covers, lifted with its shadow.
  val down=shelfRestDown(468.dp,300.dp,340.dp)
  assertEquals(SHELF_REST_FLOOR.value,down.value,1e-3f)
 }

 /** The floor leaves the lifted cover's bottom growth and shadow clear (MyGS Launcher); MyGS TV keeps its ringed cover's. */
 @Test fun restFloorClearsTheLiftedCover(){
  // MyGS Launcher: the info's top at the floor (from the game view's top) is the row's lifted cover bottom plus its shadow.
  if(BuildConfig.LAUNCHER)assertEquals((SHELF_TOP+SHELF_COVER*1.5f*FocusLook.COVER.scale.let{1f+(it-1f)/2f}+SHELF_SHADOW).value,(SHELF_PAGE_TOP+SHELF_REST_FLOOR).value,1e-3f)
  else assertEquals((24.dp+SHELF_COVER*1.5f+18.dp).value,SHELF_REST_FLOOR.value,1e-3f)
 }

 /**
  * MyGS Launcher: at rest the lifted cover's bottom stays about 32 dp above the info's top (the logo), and the info's
  * slimmer logo slot and gaps give that room back, so a full logo's buttons and facts line sit no lower than in round 5.
  */
 @Test fun liftedCoverHasAirAboveTheLogoAndTheFooterKeepsItsPlace(){
  if(!BuildConfig.LAUNCHER)return
  val coverBottom=SHELF_TOP+SHELF_COVER*1.5f*(1f+(FocusLook.COVER.scale-1f)/2f)
  val air=SHELF_PAGE_TOP+SHELF_REST_FLOOR-coverBottom
  assertTrue(air.value in 28f..36f)
  // Round 5: a 12 dp floor gap, a 108 dp logo slot, 10 dp under it and 16 dp around the buttons.
  val before=coverBottom+12.dp+108.dp+10.dp+16.dp*2
  assertTrue((coverBottom+air+SHELF_LOGO+SHELF_LOGO_GAP+SHELF_HEAD_GAP*2).value<=before.value+1e-3f)
 }

 /** MyGS Launcher: on Home the halo room rises behind the Games title, so the covers sit right under it as Apps' do. */
 @Test fun homeGamesCoversSitRightUnderTheirTitle(){
  if(BuildConfig.LAUNCHER)assertEquals(12f,(SHELF_TOP-GAMES_HALO_ROOM).value,1e-3f)
  else assertEquals(0f,GAMES_HALO_ROOM.value,1e-3f)
 }

 /**
  * MyGS Launcher: on Home the covers rest at one place under the bar, higher than round 5's (126 dp from the screen's
  * top), and the lifted cover's halo, no longer clipped at Home's top, fades out before the screen's edge.
  */
 @Test fun coversSitHighAndTheirHaloFitsOnScreen(){
  if(!BuildConfig.LAUNCHER)return
  val coverTop=Tv.SafeY-BAR_TOP_CUT+BAR_H+SHELF_TOP
  assertEquals(86f,coverTop.value,1e-3f)
  // The halo's shape reaches past the lifted cover by its spread too.
  val h=SHELF_COVER*1.5f*FocusLook.COVER.scale
  // Two sigmas of the blur (sigma = 0.577 r + 0.5): what is left at the screen's top is under 2% of the halo.
  val reach=SHELF_COVER*1.5f*((FocusLook.COVER.scale-1f)/2f)+h*((LIFT_GLOW_SPREAD-1f)/2f)+(LIFT_GLOW_BLUR*0.577f+0.5.dp)*2f
  assertTrue(coverTop>=reach)
  // And inside the row's own bounds, which a scrolling row clips just past.
  assertTrue(SHELF_TOP+SHELF_ROW_ROOM>=reach)
 }

 /** MyGS TV keeps its own Shelf insets. */
 @Test fun mygsTvKeepsItsInsets(){
  if(BuildConfig.LAUNCHER)return
  assertEquals(24.dp,SHELF_START);assertEquals(24.dp,SHELF_TOP);assertEquals(24.dp,SHELF_PAGE_TOP)
 }

 /** The focused cover, grown, lands with its edge on the shared content start, as the info does. */
 @Test fun liftedCoverStartsOnTheContentStart(){
  if(BuildConfig.LAUNCHER)assertEquals(Tv.ContentStart.value,(Tv.SafeX+SHELF_START-SHELF_COVER*((FocusLook.COVER.scale-1f)/2f)).value,1e-3f)
  assertEquals(Tv.ContentStart,Tv.SafeX+SHELF_INFO_START)
 }

 /**
  * The box a cover asks to show is scaled about its centre by its lift so far: grown, ungrown (focus back from the game
  * view) or part way, its resting box lands at the slot, never a lift past it (round 5: 10 dp past the content start).
  */
 @Test fun slotPlacesTheRestingBox(){
  // [tvFocus] reports the resting box (500 to 672) however far the cover has lifted: its start goes to the slot.
  assertEquals(392f,SlotSpec(108f,false).calculateScrollDistance(500f,172f,1920f),1e-3f)
  // Right to left: the box ending at 1620 ends at 1812.
  assertEquals(-192f,SlotSpec(108f,true).calculateScrollDistance(1448f,172f,1920f),1e-3f)
  // Already in the slot: no scroll.
  assertEquals(0f,SlotSpec(108f,false).calculateScrollDistance(108f,172f,1920f),1e-3f)
 }
 /** At rest the items under the head come in as staged, one a frame; Down lays out every one at once. */
 @Test fun detailsComeInAsStagedAtRestAndAllOnDown(){
  assertEquals(0,shelfStaged(false,0,4))
  assertEquals(2,shelfStaged(false,2,4))
  assertEquals(4,shelfStaged(false,9,4))
  assertEquals(4,shelfStaged(true,0,4))
  assertEquals(0,shelfStaged(false,-1,4))
 }
 /** Staging waits for ready, then a page that loads later stages its sections too, from where it stopped. */
 @Test fun stagingWaitsForReadyAndFollowsALatePage()=kotlinx.coroutines.runBlocking{
  val m=ShelfMorph({false},{true});var frames=0
  val waiting=launch{m.stageAhead(1){frames++}}
  kotlinx.coroutines.yield();assertEquals(0,m.staged)
  m.ready=true;androidx.compose.runtime.snapshots.Snapshot.sendApplyNotifications();waiting.join()
  assertEquals(1,m.staged)
  m.stageAhead(4){frames++}
  assertEquals(4,m.staged);assertEquals(4,frames)
 }
}
