package app.mygs.ui

import androidx.compose.ui.AbsoluteAlignment
import androidx.compose.ui.Alignment
import app.mygs.receiver.ReceiverTelemetry
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.settings.*
import app.mygs.core.stream.*

class PlayOverlayTest {
 private fun telemetry(frames:Long,dropped:Long=0,gaps:Long=0,bits:Long?=null,decode:Long?=null,present:Long?=null)=
  ReceiverTelemetry(frames,dropped,bits,0,0,gaps,0,0,null,decodeUs=decode,receiveToPresentUs=present)

 private val host=HostStats(cpuPct=23.4,cpuTemp=54.0,gpuPct=80.0,gpuTemp=67.4,ramUsedMb=12_595,ramTotalMb=32_768)

 @Test fun the_bar_shows_live_figures_only_each_with_its_colour(){
  val items=perfItems(StreamFacts("hevc",3840,2160,60,true,null),PerfSample(60,24.52,4.2,11.4),host)
  assertEquals("FPS 60 · NET 24.5 Mbps · CPU 23% 54°C · GPU 80% 67°C · RAM 12.3/32 GB · PRESENT 11 ms",items.joinToString(" · "){"${it.label} ${it.value}"})
  assertEquals(listOf(Kind.FPS,Kind.NET,Kind.CPU,Kind.GPU,Kind.RAM,Kind.TIME),items.map{it.kind})
  assertTrue(items.all{it.level==Level.OK})
  // No picture, codec or HDR, and no decode time: the bar is for what changes.
  assertTrue(items.none{"HEVC" in it.value||"3840" in it.value})
  // Every kind has its own colour.
  assertEquals(Kind.entries.size,Kind.entries.map(::kindColor).distinct().size)
  // Nothing measured yet: nothing to show.
  assertTrue(perfItems(StreamFacts("h264",1920,1080,60,false,null),null,null).isEmpty())
  // A host without a GPU reading or a temperature sensor: the rest stays.
  assertEquals(listOf("CPU" to "40%"),perfItems(null,null,HostStats(cpuPct=40.0)).map{it.label to it.value})
 }

 @Test fun the_bar_has_six_places_and_off_and_is_saved(){
  assertEquals(listOf("off","top_centre","top_left","top_right","bottom_centre","bottom_left","bottom_right"),BarPosition.CHOICES.map{it.value})
  // Left and right are the screen's sides, also in a right-to-left language.
  assertEquals(listOf(Alignment.TopCenter,AbsoluteAlignment.TopLeft,AbsoluteAlignment.TopRight,Alignment.BottomCenter,AbsoluteAlignment.BottomLeft,AbsoluteAlignment.BottomRight),BarPosition.entries.map{it.alignment()})
  assertEquals(BarPosition.TOP_CENTRE,BarPosition.of("nonsense"))
  val prefs=FakePrefs();val s=ClientSettings(prefs)
  // Top centre, and off until the player turns it on (the registry's default on every platform).
  assertEquals("top_centre",s.barPosition);assertEquals("off",BarPosition.choice(s.stats,s.barPosition))
  s.changeBar("bottom_left")
  assertTrue(ClientSettings(prefs).stats);assertEquals(BarPosition.BOTTOM_LEFT,BarPosition.of(ClientSettings(prefs).barPosition))
  // Off hides it and keeps its place for the next time.
  s.changeBar("off")
  assertFalse(ClientSettings(prefs).stats);assertEquals("bottom_left",ClientSettings(prefs).barPosition)
 }
}
