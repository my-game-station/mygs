package app.mygs.receiver.tv

import app.mygs.core.library.*
import app.mygs.core.panel.PageItem
import app.mygs.core.panel.PageSection
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ShelfToolsTest {
 @Test fun sortChecksTheSortInEffect(){
  val c=sortChoices(Filters(sort=Sort.ZA))
  assertEquals(TV_SORTS.map{it.label},c.map{it.label})
  assertEquals(listOf(false,false,true,false,false),c.map{it.on})
  assertEquals(Sort.PLAY_TIME,c.last().next.sort)
 }

 @Test fun filterShowsTheTagsInOrder()=assertEquals(listOf("Favorites","Ready to play","Never played","Downloading","Hidden","Playable first"),filterChoices(Filters()).map{it.label})

 @Test fun neverPlayedAndHiddenToggleAndCombine(){
  val c=filterChoices(Filters(favorites=true))
  assertEquals(Filters(favorites=true,neverPlayed=true),c.first{it.label=="Never played"}.next)
  assertEquals(Show.HIDDEN,c.first{it.label=="Hidden"}.next.show)
  val on=filterChoices(Filters(show=Show.HIDDEN,neverPlayed=true))
  assertTrue(on.first{it.label=="Hidden"}.on&&on.first{it.label=="Never played"}.on)
  assertEquals(Show.VISIBLE,on.first{it.label=="Hidden"}.next.show)
  assertEquals(false,on.first{it.label=="Never played"}.next.neverPlayed)
 }

 @Test fun filterTogglesFavoritesAndStatus(){
  val c=filterChoices(Filters(status=Status.READY))
  assertEquals(true,c.first{it.label=="Favorites"}.next.favorites)
  val ready=c.first{it.label=="Ready to play"}
  assertTrue(ready.on)
  // Chosen again: all games.
  assertEquals(Status.ALL,ready.next.status)
  // The other status turns this one off.
  assertEquals(Status.DOWNLOADING,c.first{it.label=="Downloading"}.next.status)
 }

 @Test fun playableFirstTogglesAndResetRestoresTheDefaults(){
  val row=filterChoices(Filters()).first{it.label=="Playable first"}
  assertTrue(row.on)
  assertEquals(Filters(playableFirst=false),row.next)
  val changed=Filters(sort=Sort.ZA,playableFirst=false)
  val choices=filterChoices(changed)
  assertEquals(changed.copy(playableFirst=true),choices.first{it.label=="Playable first"}.next)
  assertEquals(Filters(),choices.first{it.label=="Reset"}.next)
  assertTrue(filterChoices(Filters()).none{it.label=="Reset"})
 }

 private fun item(label:String)=PageItem("cards","cards",label,null,null,null,null,null,null,null,false,null,org.json.JSONObject())
 private fun section(title:String?,vararg items:PageItem)=PageSection("t","banner",null,title,null,"1",items.toList())

 @Test fun aSectionNamedByItsFirstItemShowsOneHeading(){
  assertNull(oneHeading(section("Trophies",item("Trophies"))).title)
  assertEquals("Cheats",oneHeading(section("Cheats",item("Trophies"))).title)
  assertNull(oneHeading(section(null,item("Trophies"))).title)
 }
}
