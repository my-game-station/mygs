package app.mygs.core.updates

import app.mygs.core.settings.FakePrefs
import org.junit.Assert.*
import org.junit.Test

class UpdateMemoryTest {
 private val now=1_800_000_000_000L
 private val hour=60*60*1000L
 private val sum="ab".repeat(32)
 private val file=ReleaseFile("0.60.0","https://github.com/my-game-station/mygs/releases/download/v0.60.0/mygs-tv-0.60.0.apk",sum)

 @Test fun aGoodAnswerHoldsForSixHoursAlsoOverARestart(){
  val prefs=FakePrefs();val memory=UpdateMemory(prefs)
  assertTrue("never read",memory.due(now))
  memory.good(now,null)
  for(m in listOf(memory,UpdateMemory(prefs))){
   assertFalse(m.due(now));assertFalse(m.due(now+6*hour-1));assertTrue(m.due(now+6*hour))
   assertTrue("the clock was set back",m.due(now-1))
  }
 }

 @Test fun aFailureIsTriedAgainAfterAnHourAndKeepsWhatIsKnown(){
  val prefs=FakePrefs();val memory=UpdateMemory(prefs)
  memory.good(now,file)
  val later=now+7*hour
  memory.failed(later)
  assertFalse(memory.due(later+hour-1));assertTrue(memory.due(later+hour))
  assertEquals(file,memory.found("tv","0.53.1"))
  memory.good(later+hour,null)
  assertNull("withdrawn since",memory.found("tv","0.53.1"))
 }

 @Test fun aKeptFindIsThereAgainUntilItIsInstalled(){
  val prefs=FakePrefs()
  UpdateMemory(prefs).good(now,file)
  assertEquals(file,UpdateMemory(prefs).found("tv","0.53.1"))
  for(installed in listOf("0.60.0","0.61.0","a local build"))assertNull(installed,UpdateMemory(prefs).found("tv",installed))
 }

 @Test fun aKeptFindIsCheckedAsStrictlyAsTheList(){
  assertNull(keptRelease("tv","0.60.0/../x",sum,"0.53.1"))
  for(bad in listOf("","12",sum+"0","g".repeat(64)))assertNull(bad,keptRelease("tv","0.60.0",bad,"0.53.1"))
 }

 @Test fun aVersionIsToldOncePerStartAndNotWhileQuiet(){
  val news=UpdateNews()
  assertNull("in play",news.next("0.60.0",quiet=true))
  assertEquals("0.60.0",news.next("0.60.0",quiet=false));assertNull(news.next("0.60.0",quiet=false))
  assertEquals("0.61.0",news.next("0.61.0",quiet=false))
  news.seen("0.62.0");assertNull("found by the person's own check",news.next("0.62.0",quiet=false))
 }

 @Test fun theRowSaysWhatIsThereThenHowFarItIsThenHowItEnded(){
  var pressed=0
  fun row(status:String?,working:Boolean)=updateRow("0.60.0",status,working){pressed++}
  row(null,false).let{assertEquals("MyGS 0.60.0 is available",it.text);assertEquals("Update now",it.button);it.act!!()}
  row("Downloading 42%",true).let{assertEquals("Downloading 42%",it.text);assertNull("a second press starts nothing",it.act)}
  row("Update failed",false).let{assertEquals("Update failed",it.text);assertEquals("Try again",it.button);it.act!!()}
  assertEquals(2,pressed)
 }
}
