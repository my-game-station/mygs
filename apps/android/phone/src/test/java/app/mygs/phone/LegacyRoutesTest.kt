package app.mygs.phone

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class LegacyRoutesTest {
 // Run over every Android source but tests.
 private val gate=Regex("""mygs/v1/games/[^"]*/(settings|cheats|trophies|content)|path\(game,"(settings|cheats)|/mygs/v1/extensions/[^"]*/settings|optJSONArray\("(schema|capabilities)"\)|cheats/remote/fetch""")

 @Test fun no_android_source_calls_a_route_milestone_7_removes(){
  val root=File("..").canonicalFile  // the unit test runs in apps/android/phone
  // A wrong root would scan nothing and pass: check it first.
  assertTrue(root.resolve("phone/src/main").isDirectory&&root.resolve("receiver/src/main").isDirectory)
  // The gate's sources: every Kotlin, Java and Rust file but tests and build output.
  val hits=root.walkTopDown().onEnter{it.name!="build"&&it.name!="target"&&it.name!=".gradle"}
   .filter{it.isFile&&it.extension in setOf("kt","java","rs")&&"/src/test/" !in it.path}
   .flatMap{f->f.readLines().withIndex().filter{gate.containsMatchIn(it.value)}.map{"${f.relativeTo(root)}:${it.index+1}"}}.toList()
  assertEquals(emptyList<String>(),hits)
 }
}
