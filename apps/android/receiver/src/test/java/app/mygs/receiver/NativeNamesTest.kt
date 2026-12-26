package app.mygs.receiver

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class NativeNamesTest {
  /** Android looks a native function up by package and class: a wrong name only fails when the app runs. */
  @Test fun everyNativeFunctionHasItsExportedName() {
    val declared=Regex("""external fun (\w+)""").findAll(File("src/main/java/app/mygs/receiver/Native.kt").readText())
      .map { "Java_"+Native::class.java.name.replace('.','_')+"_"+it.groupValues[1] }.toSortedSet()
    val exported=File("../native/src").walk().filter { it.extension=="rs" }
      .flatMap { Regex("""fn (Java_\w+)""").findAll(it.readText()).map { m -> m.groupValues[1] } }.toSortedSet()
    assertTrue(declared.isNotEmpty())
    assertEquals(declared,exported)
  }
}
