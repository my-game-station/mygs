package app.mygs.core.group

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class GroupFlowTest {
 private val me=Me("a".repeat(64),"Phone","phone")
 private fun status(group:GroupView?=null,incoming:List<Incoming> = emptyList(),outgoing:Outgoing?=null,removed:Boolean=false)=
  GroupStatus(me,group,incoming,outgoing,removed=removed)
 private val home=GroupView("g".repeat(64),"Home",emptyList())
 private val rows=listOf(NearbyRow("b".repeat(64),"studybook",group=false,kind="computer"),NearbyRow("c".repeat(64),"Sam",group=true,devices=3))

 @Test fun alone_status_shows_nearby(){
  val found=reduce(Screen.Alone(),Event.Nearby(rows))
  assertEquals(Screen.Alone(rows),found)
  assertEquals(Screen.Alone(rows),reduce(found,Event.Status(status())))
 }

 @Test fun asking_counts_down_and_expires(){
  val asking=reduce(Screen.Alone(),Event.Status(status(outgoing=Outgoing("r",42,"studybook",2,null))))
  assertEquals(Screen.Asking(42,"studybook",2,"r",Screen.Alone()),asking)
  val one=reduce(asking,Event.Tick)
  assertEquals(1,(one as Screen.Asking).secondsLeft)
  assertEquals(Screen.Alone(refused="expired"),reduce(one,Event.Tick))
 }

 @Test fun approving_has_three_choices_and_reject(){
  val shown=reduce(Screen.InGroup(home),Event.Status(status(home,listOf(Incoming("r","Phone","phone",listOf(17,42,88),120)))))
  shown as Screen.Approving
  assertEquals(listOf(17,42,88),shown.choices)
  assertEquals(Screen.InGroup(home),reduce(shown,Event.Picked(null)))
  assertEquals(Screen.InGroup(home),reduce(shown,Event.Picked(42)))
 }

 @Test fun request_counts_down_and_stops_at_zero(){
  val shown=reduce(Screen.InGroup(home),Event.Status(status(home,listOf(Incoming("r","Phone","phone",listOf(17,42,88),1))))) as Screen.Approving
  assertEquals(1,shown.secondsLeft)
  val zero=reduce(reduce(shown,Event.Tick),Event.Tick) as Screen.Approving
  assertEquals(0,zero.secondsLeft)
  val invited=reduce(Screen.Alone(),Event.Status(status(incoming=listOf(Incoming("i","studybook","computer",listOf(1,2,3),100,group="Sam"))))) as Screen.Invited
  assertEquals(99,(reduce(invited,Event.Tick) as Screen.Invited).secondsLeft)
 }

 @Test fun join_phase_names_the_group_first_only_when_both_are_alone(){
  val alone=Screen.Approving("r","Phone",listOf(1,2,3),"Home")
  assertEquals(JoinPhase.Name,joinPhase(alone,false))
  assertEquals(JoinPhase.Pick,joinPhase(alone,true))
  assertEquals(JoinPhase.Pick,joinPhase(alone.copy(groupNameField=null),false))
  assertEquals(JoinPhase.Pick,joinPhase(Screen.Asking(7,"studybook",75),false))
  assertEquals(JoinPhase.Pick,joinPhase(Screen.Invited("r","Sam","studybook",listOf(1,2,3)),false))
  assertEquals(JoinPhase.None,joinPhase(Screen.Alone(),false))
 }

 @Test fun group_name_field_defaults_to_home(){
  val incoming=listOf(Incoming("r","studybook","computer",listOf(1,2,3),120))
  val alone=reduce(Screen.Alone(),Event.Status(status(incoming=incoming))) as Screen.Approving
  assertEquals("Home",alone.groupNameField)
  val member=reduce(Screen.InGroup(home),Event.Status(status(home,incoming))) as Screen.Approving
  assertNull(member.groupNameField)
 }

 @Test fun refused_busy_shows_try_later(){
  val asking=Screen.Asking(42,"studybook",100,"r",Screen.Alone(rows))
  val refused=reduce(asking,Event.Refused("busy"))
  assertEquals(Screen.Alone(rows,refused="busy"),refused)
  assertTrue(refusalLine("busy").contains("Try again after the game"))
  assertEquals("studybook is busy. Try again after the game.",refusalLine("busy","studybook",null))
  assertEquals("Try again in 1:05.",refusalLine("wait",null,65))
  val fromStatus=reduce(asking,Event.Status(status(outgoing=Outgoing("r",null,"studybook",0,"busy"))))
  assertEquals("busy",(fromStatus as Screen.Alone).refused)
 }

 @Test fun removed_goes_alone(){
  val removed=reduce(Screen.InGroup(home),Event.Status(status(removed=true)))
  assertEquals(Screen.Removed,removed)
  // The next status, 30 s later or sooner, no longer names it: the notice stays until it is read.
  assertEquals(Screen.Removed,reduce(removed,Event.Status(status())))
  assertEquals(Screen.Alone(),reduce(removed,Event.Dismissed))
  // In a group again meanwhile: there is nothing left to tell.
  assertEquals(Screen.InGroup(home),reduce(removed,Event.Status(status(home))))
  assertEquals(Screen.Removed,reduce(Screen.InGroup(home),Event.RemovedReply))
 }

 /** The group gives a device its colour: the apps only draw it. Null for the only one of its kind, missing from an older library. */
 @Test fun a_member_has_the_colour_its_group_gave_it(){
  fun member(id:String,color:String)="""{"id":"$id","name":"$id","kind":"desktop","online":true,"this":false,"certificate":""$color}"""
  val status=parseStatus("""{"me":{"id":"me","name":"Me","kind":"phone"},"group":{"id":"g","name":"Home","members":[${member("a",""","color":"#e5484d" """)},${member("b",""","color":null""")},${member("c","")},${member("d",""","color":"red" """)}]}}""")
  assertEquals(listOf(0xFFE5484D.toInt(),null,null,null),status.group!!.members.map{it.color})
 }
}
