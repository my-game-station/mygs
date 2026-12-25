package app.mygs.receiver.tv

import android.media.tv.TvInputInfo
import app.mygs.receiver.R
import org.junit.Assert.assertEquals
import org.junit.Test

class InputsTest {
 @Test fun labels(){
  assertEquals("HDMI 2",inputLabel(TvInputInfo.TYPE_HDMI,2,null))
  assertEquals("AV",inputLabel(TvInputInfo.TYPE_COMPOSITE,null,null))
  assertEquals("PlayStation",inputLabel(TvInputInfo.TYPE_HDMI,1,"PlayStation"))
  assertEquals("Input",inputLabel(TvInputInfo.TYPE_OTHER,null,null))
 }

 @Test fun the_tile_uses_the_connector_type_even_when_renamed(){
  val ports=listOf(
   TvInputInfo.TYPE_HDMI to R.drawable.ic_port_hdmi,
   TvInputInfo.TYPE_DISPLAY_PORT to R.drawable.ic_port_displayport,
   TvInputInfo.TYPE_COMPOSITE to R.drawable.ic_port_composite,
   TvInputInfo.TYPE_COMPONENT to R.drawable.ic_port_component,
   TvInputInfo.TYPE_SVIDEO to R.drawable.ic_port_s_video,
   TvInputInfo.TYPE_SCART to R.drawable.ic_port_scart,
   TvInputInfo.TYPE_VGA to R.drawable.ic_port_vga,
   TvInputInfo.TYPE_DVI to R.drawable.ic_port_dvi,
   TvInputInfo.TYPE_TUNER to R.drawable.ic_port_antenna,
  )
  for((type,icon) in ports){
   val input=HomeInput("port","Console",true,0,type)
   assertEquals(icon,inputIcon(input.type))
  }
  assertEquals(R.drawable.ic_port_generic,inputIcon(-1))
 }

 @Test fun portOrder(){
  val all=listOf(HomeInput("h3","HDMI 3",true,3,TvInputInfo.TYPE_HDMI),HomeInput("av","AV",false,inputPlace(TvInputInfo.TYPE_COMPOSITE,null),TvInputInfo.TYPE_COMPOSITE),HomeInput("h1","HDMI 1",true,1,TvInputInfo.TYPE_HDMI))
  assertEquals(listOf("h1","h3","av"),visibleInputs(all,emptySet()).map{it.id})
 }

 @Test fun hiddenLeftOut(){
  assertEquals(listOf("h1"),visibleInputs(listOf(HomeInput("h1","HDMI 1",true,1,TvInputInfo.TYPE_HDMI),HomeInput("h2","HDMI 2",true,2,TvInputInfo.TYPE_HDMI)),setOf("h2")).map{it.id})
 }

 @Test fun hdmiPortsCountInHardwareOrder(){
  // The TV numbers its HDMI inputs by the hardware id's last number (HW4, HW5, HW6 are HDMI 1, 2, 3).
  assertEquals(listOf(1,2,3),hdmiPorts(listOf("x/.HDMIInputService/HW6","x/.HDMIInputService/HW4","x/.HDMIInputService/HW5")).let{m->listOf("x/.HDMIInputService/HW4","x/.HDMIInputService/HW5","x/.HDMIInputService/HW6").map{m[it]}})
 }
}
