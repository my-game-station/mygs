package app.mygs.phone.settings

import app.mygs.core.panel.parsePage
import app.mygs.core.settings.ClientSettings
import app.mygs.phone.game.FakePrefs
import app.mygs.core.settings.RowSpec
import app.mygs.core.settings.bundledPage
import app.mygs.core.settings.describedGroups
import app.mygs.core.settings.withAdvanced
import app.mygs.core.settings.withChrome
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import app.mygs.core.settings.SettingInfo
import app.mygs.core.settings.RowGroup
import app.mygs.core.settings.GroupIcon

class SettingsCategoryTest {
 @Test fun an_old_emulators_category_opens_app(){
  assertEquals(Cat.APP,settingsCategory("emulators"))
  assertEquals(Cat.EXTENSIONS,settingsCategory("extensions"))
  assertEquals("Add-ons",Cat.EXTENSIONS.label)
 }
 @Test fun categories_and_groups_keep_their_order(){
  // The served pages are the first five, in the host's page ids; Extensions and About stay drawn here.
  assertEquals(listOf("app","picture","streaming","input","stats","extensions","about"),Cat.entries.map{it.id})
 }
 /** A host from before this change serves the phone a Library layout; the row is not drawn, and its neighbours are. */
 @Test fun an_older_hosts_library_layout_is_not_drawn(){
  val row={k:String->RowSpec.Toggle(k,SettingInfo("",""),false){}}
  val groups=listOf(RowGroup("look","Look",GroupIcon.Section("look"),listOf(row("appearance.library_layout"),row("app.language"))))
  assertEquals(listOf("app.language"),withoutLayout(groups).flatMap{it.all}.map{it.key})
 }
 /** A build without the updater (-PmygsUpdates=false) leaves the served update check out and keeps the rest. */
 @Test fun without_the_updater_there_is_no_update_check(){
  val row={k:String->RowSpec.Toggle(k,SettingInfo("",""),false){}}
  val groups=listOf("app.language","updates.check_host").map{RowGroup(it,it,GroupIcon.Section(it),listOf(row(it)))}
  fun keys(updates:List<RowSpec>?)=withChrome(groups,ClientSettings(FakePrefs()),{},updates=updates).map{g->g.rows.map{it.key}}
  assertEquals(listOf(listOf("app.language")),keys(null))
  assertEquals(listOf(listOf("app.language"),listOf("updates.check_host","updates.install")),keys(listOf(row("updates.install"))))
 }
 /**
  * The served categories hold no Back row, so focus never lands on one; Back leaves an Advanced page through the
  * screen's hook (SettingsScreen), which [withAdvanced] gives nothing to draw for. Every page opens on a row.
  */
 @Test fun b_is_back_and_focus_never_lands_on_back(){
  val bundle=generateSequence(File(System.getProperty("user.dir")).absoluteFile){it.parentFile}
   .map{File(it,"apps/android/core/src/main/assets/settings/phone.json")}.first{it.isFile}.readText()
  val s=ClientSettings(FakePrefs())
  for(cat in listOf(Cat.APP,Cat.PICTURE,Cat.STREAMING,Cat.INPUT,Cat.STATS)){
   val groups=withChrome(describedGroups(parsePage(bundledPage(bundle,cat.id)!!),"Den"){},s,{},{})
   val pages=listOf(withAdvanced(groups,null){})+groups.filter{it.advanced.isNotEmpty()}.map{g->withAdvanced(groups,g.id){}}
   for(page in pages){
    val rows=page.flatMap{it.rows}
    assertTrue(cat.id,rows.isNotEmpty())
    assertFalse(cat.id,rows.any{it.info.title=="Back"||it.key.contains("back")})
    // The first row takes focus: never a locked row on a phone's own page.
    assertFalse(cat.id,rows.first() is RowSpec.Locked)
   }
  }
 }
}
