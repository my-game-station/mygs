package app.mygs.phone.library

import org.junit.Test

class LibrarySearchTest {
 // design.md 12: icon-only buttons have labels for TalkBack.
 @Test fun the_top_bars_icon_chips_have_labels() {
  val bar=java.io.File("src/main/java/app/mygs/phone/TopBar.kt").readText()
  for(label in listOf("Search","Filter & sort","Add device","More","Notifications"))org.junit.Assert.assertTrue(label,Regex("""\bTool\(R\.drawable\.\w+,"$label"""").containsMatchIn(bar))
  // Tool says its label both as a chip sideways and as a round button upright.
  val tool=bar.substringAfter("private fun Tool(").substringBefore("\n}\n")
  org.junit.Assert.assertEquals(2,Regex.fromLiteral("semantics{contentDescription=tr(label)}").findAll(tool).count())
 }
}
