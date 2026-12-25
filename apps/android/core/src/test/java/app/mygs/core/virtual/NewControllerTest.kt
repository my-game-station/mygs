package app.mygs.core.virtual

import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.settings.FakePrefs
import org.junit.Assert.*
import org.junit.Test

class NewControllerTest {
 @Test fun a_new_controller_copies_its_kinds_layout_under_a_new_id() {
  for((t,from) in listOf(Template.XBOX to "default-xbox",Template.PS5 to "default-ps5",Template.KEYBOARD_MOUSE to "default-kbm")){
   val source=defaults().single{it.id==from}
   val vc=newController(t,"Mine")
   assertEquals("Mine",vc.name);assertEquals(source.kind,vc.kind);assertEquals(source.controls,vc.controls)
   assertNotEquals(from,vc.id)
  }
 }

 @Test fun motion_only_is_a_ps5_holding_only_the_sensors() {
  val vc=newController(Template.MOTION,"Motion")
  assertEquals(Kind.PS5,vc.kind)
  assertEquals(listOf(Control.Gyro::class,Control.Accelerometer::class,Control.Vibration::class),vc.controls.map{it::class})
  // It can be saved and read back whole, and the host is told it has motion.
  val store=VirtualControllers(FakePrefs())
  assertTrue(store.save(vc));assertEquals(vc,store.all().single{it.id==vc.id})
  assertTrue(ControllerChoice.capabilities(vc)!!.motion)
 }

 @Test fun games_are_listed_under_the_controller_they_default_to_while_it_exists() {
  fun title(name:String,sourceId:String)=Title("h:$sourceId",name,listOf(Game("h",sourceId.repeat(8),name,"name:$name",true,true,false,"steam",false,sourceId)))
  val portal=title("Portal 2","620");val hades=title("Hades","1145360");val other=title("Celeste","504230")
  val store=VirtualControllers(FakePrefs())
  val mine=newController(Template.XBOX,"Mine");store.save(mine)
  setGameDefault(store,portal,mine.id);setGameDefault(store,hades,"default-ps5");setGameDefault(store,other,"gone")
  assertEquals(mapOf(mine.id to listOf("Portal 2"),"default-ps5" to listOf("Hades")),gamesByController(store,listOf(portal,hades,other)))
  store.delete(mine.id)
  assertEquals(mapOf("default-ps5" to listOf("Hades")),gamesByController(store,listOf(portal,hades,other)))
 }
}
