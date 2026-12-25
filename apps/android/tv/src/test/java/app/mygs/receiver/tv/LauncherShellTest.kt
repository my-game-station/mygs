package app.mygs.receiver.tv

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LauncherShellTest {
 @Test fun xSearchesExceptOnTheShelf() {
  assertTrue(xSearches(Route.Home(Tab.LIBRARY),HomeRow.APPS))
  assertFalse(xSearches(Route.Home(Tab.LIBRARY),HomeRow.GAMES))
  assertTrue(xSearches(Route.Home(Tab.SETTINGS),HomeRow.GAMES))
  assertFalse(xSearches(Route.Game("k"),HomeRow.APPS))
 }

 @Test fun settingsSitsOnACalmBackdrop() {
  assertTrue(calmBackdrop(Route.Home(Tab.SETTINGS)))
  assertFalse(calmBackdrop(Route.Home(Tab.LIBRARY)))
  assertFalse(calmBackdrop(Route.Game("k")))
 }

 @Test fun onlyGamesShowTheGamesArt() {
  assertTrue(gradientBackdrop(Route.Home(Tab.LIBRARY),HomeRow.APPS))
  assertTrue(gradientBackdrop(Route.Home(Tab.LIBRARY),HomeRow.INPUTS))
  assertTrue(gradientBackdrop(Route.Home(Tab.SETTINGS),HomeRow.GAMES))
  assertTrue(gradientBackdrop(Route.Home(Tab.DEVICES),HomeRow.GAMES))
  assertFalse(gradientBackdrop(Route.Home(Tab.LIBRARY),HomeRow.GAMES))
  assertFalse(gradientBackdrop(Route.Game("k"),HomeRow.APPS))
 }
}
