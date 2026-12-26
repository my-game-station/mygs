package app.mygs.receiver.tv

import org.junit.Assert.*
import org.junit.Test

class TvStartupTest {
 @Test fun keptAppsPreservePackageLabelsOrderAndMenuCapabilities(){
  val apps=listOf(HomeApp("z.tv","Télévision",removable=false),HomeApp("a.app","A \"label\"",tv=false))
  assertEquals(apps,restoreApps(keepApps(apps)))
  assertEquals(emptyList<HomeApp>(),restoreApps(keepApps(emptyList())))
  assertNull(restoreApps(null))
  assertNull(restoreApps("damaged"))
  assertNull(restoreApps("""[["pkg","label",true,true],[]]"""))
 }

 @Test fun gamesTakeInitialFocusOnlyFromAnUntouchedAppsTile(){
  assertTrue(startOnGames("games",appsFocused=true,gamesReady=true,interacted=false))
  assertFalse(startOnGames("apps",appsFocused=true,gamesReady=true,interacted=false))
  assertFalse(startOnGames("games",appsFocused=false,gamesReady=true,interacted=false))
  assertFalse(startOnGames("games",appsFocused=true,gamesReady=false,interacted=false))
  assertFalse(startOnGames("games",appsFocused=true,gamesReady=true,interacted=true))
 }
}

class TvCoverPriorityTest {
 @Test fun nextPageFollowsTheDirectionOfTravel(){
  assertEquals(5..7, nextCoverPage(2,4,3,10,forward=true))
  assertEquals(0..1, nextCoverPage(2,4,3,10,forward=false))
  assertEquals(IntRange.EMPTY, nextCoverPage(0,4,3,10,forward=false))
  assertEquals(9..9, nextCoverPage(6,8,3,10,forward=true))
 }
}
