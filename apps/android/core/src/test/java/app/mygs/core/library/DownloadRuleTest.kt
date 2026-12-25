package app.mygs.core.library

import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DownloadRuleTest {
 @Test fun follows_all_cases_in_the_shared_download_rule() {
  val workingDir = File(checkNotNull(System.getProperty("user.dir"))).absoluteFile
  val root = generateSequence(workingDir) { it.parentFile }
   .first { File(it, ".git").exists() }
  val table = JSONObject(File(root, "core/download-rule.json").readText())
  assertEquals(2, table.getInt("version"))
  val cases = table.getJSONArray("cases")
  assertTrue(cases.length() >= 8)
  for (i in 0 until cases.length()) {
   val case = cases.getJSONObject(i)
   val selected = case.getJSONObject("selected")
   val expect = case.getJSONObject("expect")
   val expected = when (expect.getString("result")) {
    "start" -> DownloadAnswer.Start
    "confirm" -> DownloadAnswer.Confirm(expect.getString("host"))
    else -> DownloadAnswer.None
   }
   val viewer = case.get("viewer") as? String
   assertEquals(case.getString("name"), expected,
    downloadRule(viewer, selected.getString("host"), selected.getBoolean("downloadable")))
  }
 }

 @Test fun a_copy_downloads_only_when_not_installed_online_with_install_and_a_store() {
  val copy = Game(
   hostId = "den", id = "a", name = "Game", titleKey = "game", installed = false, ready = false,
   running = false, source = "steam", hasLogo = false, store = "steam", installCapabilities = listOf("install"),
  )
  assertTrue(copy.downloadable { true })
  assertFalse(copy.downloadable { false })
  assertFalse(copy.copy(installed = true).downloadable { true })
  assertFalse(copy.copy(installCapabilities = emptyList()).downloadable { true })
  assertFalse(copy.copy(store = null).downloadable { true })
 }
}
