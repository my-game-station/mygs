package app.mygs.receiver.tv

import app.mygs.receiver.tv.RemoteBack.Action
import org.junit.Assert.assertEquals
import org.junit.Test

class RemoteBackTest {
 @Test fun theFirstBackOpensTheOverlayOnItsReleaseAndAndroidGetsNeitherHalf(){
  val b=RemoteBack()
  // The press never reaches Compose, where a focus exit would take it and leave the release with nothing to open.
  assertEquals(Action.SWALLOW,b.key(down=true,repeat=0,canceled=false,closed=true))
  assertEquals(Action.SWALLOW,b.key(down=true,repeat=1,canceled=false,closed=true))
  assertEquals(Action.OPEN,b.key(down=false,repeat=0,canceled=false,closed=true))
 }

 @Test fun withTheOverlayOpenBackStaysWithItsHandlers(){
  val b=RemoteBack()
  assertEquals(Action.PASS,b.key(down=true,repeat=0,canceled=false,closed=false))
  // Released after the overlay closed on it: not a new press that opens it again.
  assertEquals(Action.PASS,b.key(down=false,repeat=0,canceled=false,closed=true))
 }

 @Test fun aCancelledReleaseOrOneAfterTheOverlayOpenedAnotherWayOpensNothing(){
  val b=RemoteBack()
  b.key(down=true,repeat=0,canceled=false,closed=true)
  assertEquals(Action.SWALLOW,b.key(down=false,repeat=0,canceled=true,closed=true))
  b.key(down=true,repeat=0,canceled=false,closed=true)
  assertEquals(Action.SWALLOW,b.key(down=false,repeat=0,canceled=false,closed=false))
  // Focus lost while held: the release is Android's again.
  b.key(down=true,repeat=0,canceled=false,closed=true);b.reset()
  assertEquals(Action.PASS,b.key(down=false,repeat=0,canceled=false,closed=true))
 }
}
