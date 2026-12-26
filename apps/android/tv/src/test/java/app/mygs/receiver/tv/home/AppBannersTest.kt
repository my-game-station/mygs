package app.mygs.receiver.tv

import android.content.Intent
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class AppBannersTest{
 @Test fun aPictureIsNeverShrunkToLessThanHalfInOneStep(){
  assertEquals(1,drawnTimes(320,352))
  assertEquals(1,drawnTimes(703,352))
  assertEquals(2,drawnTimes(1280,352))
  assertEquals(4,drawnTimes(1920,352))
  assertEquals(8,drawnTimes(100_000,352))
 }

 @get:Rule val temp=TemporaryFolder()
 private val a=HomeApp("first.app","First",version=12,updated=100)
 private val b=HomeApp("second.app","Second",version=4,updated=200)

 @Test fun packageEventsKeepTheOldTileThroughReplacementAndRefreshOnlyTheirPackage(){
  assertNull(changedPackage(Intent.ACTION_PACKAGE_REMOVED,a.pkg,replacing=true))
  assertEquals(a.pkg,changedPackage(Intent.ACTION_PACKAGE_ADDED,a.pkg,replacing=true))
  assertEquals(a.pkg,changedPackage(Intent.ACTION_PACKAGE_REMOVED,a.pkg,replacing=false))
  val refreshed=refreshAppBanners(listOf(a,b),listOf(a,b),a.pkg)
  assertNotEquals(bannerKey(a,160,176),bannerKey(refreshed[0],160,176))
  assertEquals(b,refreshed[1])
  assertEquals(refreshed,refreshAppBanners(refreshed,listOf(a,b),null))
  assertEquals(listOf(b),refreshAppBanners(refreshed,listOf(b),a.pkg))
  assertEquals(refreshed,restoreApps(keepApps(refreshed)))
 }

 @Test fun onlyTheLauncherItselfIsLeftOutOfItsApps(){
  assertFalse(showsApp("app.mygs.launcher","app.mygs.launcher"))
  assertTrue(showsApp("app.mygs.tv","app.mygs.launcher"))
  assertTrue(showsApp("first.app","app.mygs.launcher"))
 }

 @Test fun cacheKeysSeparateVersionsAndDensitiesAndPruningLeavesOtherAppsAlone(){
  val dir=temp.newFolder()
  val aOld=bannerKey(a,160,176)
  val aNew=bannerKey(a.copy(version=13),160,176)
  val bSmall=bannerKey(b,160,176)
  val bLarge=bannerKey(b,320,176)
  assertEquals(4,setOf(aOld,aNew,bSmall,bLarge).size)
  for(key in listOf(aOld,aNew,bSmall,bLarge))dir.resolve(key).writeText("banner")
  pruneBannerFiles(dir,listOf(a.copy(version=13),b))
  assertEquals(setOf(aNew,bSmall,bLarge),dir.list()!!.toSet())
  pruneBannerFiles(dir,listOf(b))
  assertEquals(setOf(bSmall,bLarge),dir.list()!!.toSet())
 }

 @Test fun readsTheOldKeptAppFormat(){
  assertEquals(listOf(HomeApp("old.app","Old")),restoreApps("""[["old.app","Old",true,true]]"""))
 }
}
