package app.mygs.receiver.tv

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.*
import org.junit.Test

class LauncherSettleTest{
 @Test fun waitsForRowsAndRestartsQuietTimeOnNewContent()=runBlocking{
  val change=MutableStateFlow(0)
  val timers=Channel<CompletableDeferred<Unit>>(Channel.UNLIMITED)
  val settled=async{
   awaitQuietStart(change,{it>0}){ms->
    assertEquals(1_000L,ms)
    val elapse=CompletableDeferred<Unit>()
    timers.send(elapse)
    elapse.await()
   }
  }
  withTimeout(5_000){
   change.value=1
   val first=timers.receive()
   change.value=2
   val latest=timers.receive()
   first.complete(Unit)
   assertFalse(settled.isCompleted)
   latest.complete(Unit)
   settled.await()
   change.value=3
   assertTrue(timers.tryReceive().isFailure)
  }
 }

 @Test fun unresolvedRowsNeverStartTheTimer(){
  runBlocking{
   val result=runCatching{awaitQuietStart(flowOf(false),{it}){fail("The row is still pending")}}
   assertTrue(result.exceptionOrNull() is NoSuchElementException)
  }
 }
}
