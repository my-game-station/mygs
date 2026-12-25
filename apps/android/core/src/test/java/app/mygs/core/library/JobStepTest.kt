package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class JobStepTest {
 private fun job(state:String,step:String?,progress:String="""{"done":0,"total":100}""",inProgress:Boolean=false)=parseJobs(
  """{"jobs":[{"id":"j","kind":"download","store":"steam","game_id":"steam:620","category":"downloads","status":"steam cooldown 429",
  "phase":{"state":"$state"},${if(step!=null&&!inProgress)"\"step\":\"$step\"," else ""}
  "progress":${if(step!=null&&inProgress)progress.dropLast(1)+",\"step\":\"$step\"}" else progress}}]}""").single()

 @Test fun aStepFromTheFixedSetIsReadFromTheJobOrItsProgress(){
  assertEquals("Signing in to Steam",job("running","Signing in to Steam").step)
  assertEquals("Preparing",job("running","Preparing",inProgress=true).step)
  // Anything outside the host's set is dropped, so no technical text reaches the screen.
  assertNull(job("running","HTTP 429 from cm2").step)
 }

 @Test fun aStepIsTheLabelWithASpinnerAndNoPercentText(){
  val s=coverStatus(job("running","Starting download"))
  assertEquals("Starting download",s.label)
  assertTrue(s.busy)
  // A retrying job says its step, not "Retrying" or the host's reason.
  val retry=coverStatus(job("waiting_retry","Waiting for Steam"))
  assertEquals("Waiting for Steam",retry.label)
  assertTrue(retry.busy)
 }

 @Test fun aPausedOrFailedJobShowsNoStep(){
  val paused=coverStatus(job("paused_by_user","Preparing"))
  assertEquals("steam cooldown 429",paused.label)
  assertFalse(paused.busy)
  assertFalse(coverStatus(job("failed","Preparing")).busy)
  assertFalse(coverStatus(job("running",null)).busy)
 }
}
