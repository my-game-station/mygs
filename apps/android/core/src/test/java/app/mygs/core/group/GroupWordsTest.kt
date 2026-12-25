package app.mygs.core.group

import org.junit.Test
import org.junit.Assert.assertEquals

class GroupWordsTest {
 private fun w(code:String,device:String?="Box",wait:Int?=null)=GroupWords.refusal(code,device,wait)

 @Test fun every_code_has_its_words(){
  assertEquals("Box is busy. Try again after the game.",w("busy"))
  assertEquals("That number did not match.",w("wrong-pick"))
  assertEquals("Box said no.",w("rejected"))
  assertEquals("The request timed out.",w("expired"))
  assertEquals("The group is full.",w("full"))
  assertEquals("Try again in 1:05.",w("wait",wait=65))
  assertEquals("A request is already waiting.",w("waiting"))
  assertEquals("Could not reach Box.",w("connection-required"))
  assertEquals("This device was removed from the group.",w("removed"))
  assertEquals("Box does not know this device yet.",w("not-member"))
  assertEquals("Update MyGS on Box.",w("update-required"))
  assertEquals("Installing from other devices is off on Box.",w("remote-install-off"))
  assertEquals("Removing from other devices is off on Box.",w("remote-uninstall-off"))
  assertEquals("Something went wrong.",w("nope"))
 }

 @Test fun missing_device_reads_this_device(){
  assertEquals("This device is busy. Try again after the game.",w("busy",null))
  assertEquals("Could not reach this device.",w("connection-required",null))
 }
}
