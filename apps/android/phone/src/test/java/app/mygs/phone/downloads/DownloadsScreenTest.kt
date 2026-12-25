package app.mygs.phone.downloads

import app.mygs.core.library.GameJob
import app.mygs.core.library.HostStatus
import app.mygs.core.library.HostView
import app.mygs.core.library.jobRows
import app.mygs.core.hosts.PairedHost
import org.junit.Assert.assertEquals
import org.junit.Test

class DownloadsScreenTest {
 private val job=GameJob("download","steam","steam:1","running","","","",0.42f,100.0,1,id="a",category="downloads",title="Game",done=42L shl 20,total=100L shl 20,rate=2L shl 20,eta=30)
 private fun line(j:GameJob,online:Boolean=true)=downloadLine(jobRows(listOf("den" to listOf(j)),tidy=true).single(),"Den",online,130_000)

 @Test fun a_line_says_where_how_far_and_how_long(){
  assertEquals("Den · Downloading · 42% · 30 s left · 42 MB of 100 MB · 2 MB/s",line(job))
  // A step has no percent, a queued or paused job no time, and a device that is away says so.
  assertEquals("Den · Signing in to Steam",line(job.copy(step="Signing in to Steam",fraction=0.02f,done=null,total=null,rate=null,eta=null)))
  assertEquals("Den · Queued",line(job.copy(state="queued",done=null,total=null)))
  assertEquals("Den · Paused · 42% · 42 MB of 100 MB",line(job.copy(state="paused_by_user")))
  assertEquals("Den · Offline · 42% · 42 MB of 100 MB",line(job,online=false))
  assertEquals("Den · Installed · 100 MB · Just now",line(job.copy(state="completed",done=100L shl 20)))
  assertEquals("Den · Cancelled · Just now",line(job.copy(state="cancelled")))
 }
 @Test fun the_tab_counts_what_is_at_work_on_devices_that_answer(){
  fun host(id:String,status:HostStatus)=HostView(PairedHost(id,id,"192.0.2.1:9",ByteArray(0)),status,jobs=listOf(job,job.copy(id="q",state="queued"),job.copy(id="d",state="completed"),job.copy(id="g",category="game")))
  assertEquals(2,jobsAtWork(listOf(host("a",HostStatus.ONLINE),host("b",HostStatus.OFFLINE))))
 }
}
