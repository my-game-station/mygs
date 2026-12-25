package app.mygs.receiver.tv

import org.junit.Assert.*
import org.junit.Test

class KeptInputsTest{
 @Test fun roundTripsLabelsIdentityAndConnectionState(){
  val inputs=listOf(HomeInput("port/2","Console \"2\"",true,2,1007),HomeInput("port/1","AV",false,103,3))
  assertEquals(inputs,restoreInputs(keepInputs(inputs)))
 }

 @Test fun distinguishesAnEmptyScanFromAMissingOrBadCache(){
  assertEquals(emptyList<HomeInput>(),restoreInputs(keepInputs(emptyList())))
  assertNull(restoreInputs(null))
  assertNull(restoreInputs("[[\"port\",\"HDMI\",true]]"))
  assertNull(restoreInputs("{bad"))
 }

 @Test fun onlyAnEnabledRowWithNoKeptScanNeedsAStartupScan(){
  assertTrue(needsStartupInputScan(true,null))
  assertFalse(needsStartupInputScan(true,emptyList()))
  assertFalse(needsStartupInputScan(false,null))
 }

 @Test fun refreshesReadSignalChangesOffTheCollectorThread()=kotlinx.coroutines.runBlocking{
  val caller=Thread.currentThread()
  val input=HomeInput("port/2","HDMI 2",false,2,1007)
  var connected=false
  val scans=mutableListOf<List<HomeInput>>()
  inputScans(kotlinx.coroutines.flow.flowOf(Unit,Unit)){
   assertNotSame(caller,Thread.currentThread())
   listOf(input.copy(connected=connected)).also{connected=true}
  }.collect{scans+=it}
  assertEquals(listOf(listOf(input),listOf(input.copy(connected=true))),scans)
 }
}
