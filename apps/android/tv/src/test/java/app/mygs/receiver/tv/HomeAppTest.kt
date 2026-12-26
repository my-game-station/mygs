package app.mygs.receiver.tv

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Test

/** MyGS TV and MyGS Launcher are one app: only what makes the Launcher the TV's home screen may ask which one it is. */
class HomeAppTest {
 @Test fun onlyTheHomeScreensOwnPartsDiffer(){
  val src=listOf("src/main/java","tv/src/main/java").map(::File).first{it.isDirectory}.resolve("app/mygs/receiver")
  fun using(word:String)=src.walk().filter{it.extension=="kt"&&word in it.readText()}.map{it.name}.toSortedSet().toList()
  // The flag has one source.
  assertEquals(listOf("HomeApp.kt"),using("BuildConfig.LAUNCHER"))
  assertEquals(listOf(
   "HomeApp.kt",
   "JobsScreen.kt",       // Open Home or Open Library
   "LibraryScreen.kt",    // B on an empty Library
   "NoticePanel.kt",      // other apps' notifications
   "SettingsPages.kt",    // where Show date is
   "SettingsScreen.kt",   // Settings > Home, Android Settings, Turn off after
   "ShelfScreen.kt",      // B on the first cover
   "Shortcuts.kt",        // Apps and inputs
   "SystemSearch.kt",     // apps in the search's hint
   "TvActivity.kt",       // the Home button, apps and inputs, Turn off after, its own update
   "TvApp.kt",            // the first tab's name, Back on it, Up from the games
  ),using("HOME_APP"))
 }
}
