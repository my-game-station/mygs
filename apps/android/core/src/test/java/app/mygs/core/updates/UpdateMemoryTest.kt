package app.mygs.core.updates

import app.mygs.core.settings.FakePrefs
import org.junit.Assert.*
import org.junit.Test

class UpdateMemoryTest {
 private val now=1_800_000_000_000L
 private val hour=60*60*1000L
 private val sum="ab".repeat(32)
 private val file=ReleaseFile("0.60.0","https://github.com/my-game-station/mygs/releases/download/v0.60.0/mygs-tv-0.60.0.apk",sum)

 @Test fun aGoodAnswerHoldsForThreeHoursAlsoOverARestart(){
  val prefs=FakePrefs();val memory=UpdateMemory(prefs)
  assertTrue("never read",memory.due(now,false))
  memory.good(now,null)
  for(m in listOf(memory,UpdateMemory(prefs))){
   assertFalse(m.due(now,false));assertFalse(m.due(now+3*hour-1,false));assertTrue(m.due(now+3*hour,false))
   assertFalse("opened again at once",m.due(now+hour/2-1,true));assertTrue("opened after a break",m.due(now+hour/2,true))
   assertTrue("the clock was set back",m.due(now-1,false))
  }
 }

 @Test fun aFailureIsTriedAgainAfterAQuarterAndKeepsWhatIsKnown(){
  val prefs=FakePrefs();val memory=UpdateMemory(prefs)
  memory.good(now,file)
  val later=now+7*hour
  memory.failed(later)
  assertFalse(memory.due(later+hour/4-1,true));assertTrue(memory.due(later+hour/4,false))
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

 @Test fun aVersionIsToldOnceADayAlsoOverARestartAndNotWhileQuiet(){
  val prefs=FakePrefs();val news=UpdateNews(prefs)
  assertNull("in play",news.next("0.60.0",quiet=true,now))
  assertEquals("0.60.0",news.next("0.60.0",quiet=false,now))
  assertNull("opened again",UpdateNews(prefs).next("0.60.0",quiet=false,now+23*hour))
  assertEquals("a newer one at once","0.61.0",UpdateNews(prefs).next("0.61.0",quiet=false,now+23*hour))
  assertNull(news.next("0.61.0",quiet=false,now+46*hour));assertEquals("0.61.0",news.next("0.61.0",quiet=false,now+47*hour))
  news.seen("0.62.0",now);assertNull("found by the person's own check",news.next("0.62.0",quiet=false,now+hour))
 }

 @Test fun theRowSaysWhatIsThereThenHowFarItIsThenHowItEnded(){
  var pressed=0
  fun row(step:UpdateStep,status:String?=null,percent:Int=0)=updateRow("0.60.0","0.53.1",step,status,percent){pressed++}
  row(UpdateStep.READY).let{assertEquals("MyGS 0.60.0 is available",it.title);assertEquals("You have 0.53.1",it.note);assertEquals("Update now",it.button);assertNull(it.percent);it.act!!()}
  row(UpdateStep.DOWNLOAD,"Downloading 42%",42).let{assertEquals("Updating MyGS to 0.60.0",it.title);assertEquals("Downloading 42%",it.note);assertEquals(42,it.percent);assertNull(it.button);assertNull("a second press starts nothing",it.act)}
  row(UpdateStep.CONFIRM,"Confirm installation").let{assertEquals("MyGS 0.60.0 is ready",it.title);assertNull(it.percent);assertNull(it.act)}
  row(UpdateStep.STOPPED,"Update failed").let{assertEquals("MyGS 0.60.0 is available",it.title);assertEquals("Update failed",it.note);assertEquals("Try again",it.button);it.act!!()}
  assertEquals(2,pressed)
 }
}
