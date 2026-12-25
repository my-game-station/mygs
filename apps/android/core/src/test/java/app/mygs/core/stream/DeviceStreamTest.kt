package app.mygs.core.stream

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.FakePrefs
import app.mygs.core.hosts.PairedHost

class DeviceStreamTest {
 @Test fun olderHostsDoNotShowTestConnection(){
  assertFalse(DeviceStream.supportsTest(null))
  assertFalse(DeviceStream.supportsTest(JSONObject("""{"ok":false,"reason":"unsupported"}""")))
  assertTrue(DeviceStream.supportsTest(JSONObject("""{"ok":true,"connection_test":true}""")))
 }

 /** A host applies the values it kept for a device over the device's own: they are cleared once per host. */
 @Test fun values_a_host_kept_for_this_device_are_cleared_once(){
  val s=ClientSettings(FakePrefs())
  val den=PairedHost("den","Den","10.0.0.2",ByteArray(0))
  val sent=mutableListOf<JSONObject>()
  // No answer: asked again next time.
  DeviceStream.forget(den,s){sent+=it;null}
  DeviceStream.forget(den,s){sent+=it;JSONObject("""{"ok":true,"values":{}}""")}
  DeviceStream.forget(den,s){sent+=it;null}
  assertEquals(2,sent.size)
  assertEquals(setOf("display.resolution","display.fps","streaming.video_codec","streaming.bitrate","display.hdr"),sent[0].keys().asSequence().toSet())
  assertTrue(sent[0].keys().asSequence().all{sent[0].isNull(it)})
  // Each host keeps its own.
  DeviceStream.forget(PairedHost("loft","Loft","10.0.0.3",ByteArray(0)),s){sent+=it;null}
  assertEquals(3,sent.size)
 }

 /** There are no per-host values on the TV and phone: a connection test's suggestion becomes the device's own Settings. */
 @Test fun a_test_suggestion_is_saved_as_this_devices_own_settings(){
  val s=ClientSettings(FakePrefs())
  s.changeFps(120)
  DeviceStream.use(JSONObject("""{"display.resolution":"1920x1080","display.fps":60,"streaming.bitrate":30,"streaming.video_codec":"hevc"}"""),s)
  assertEquals(listOf<Any?>(1080,null,60,30,"hevc"),listOf(s.resolution,s.exactResolution,s.fps,s.bitrateMbps,s.codec))
  // A size that is not one of the listed heights is kept exactly; Automatic bitrate is 0; an unknown codec and a missing part change nothing.
  DeviceStream.use(JSONObject("""{"display.resolution":"2560x1080","streaming.bitrate":0,"streaming.video_codec":"vp9"}"""),s)
  assertEquals(listOf<Any?>("2560x1080",0,"hevc"),listOf(s.exactResolution,s.bitrateMbps,s.codec))
  DeviceStream.use(JSONObject("""{"display.fps":1000}"""),s)
  DeviceStream.use(JSONObject(),s)
  assertEquals(listOf<Any?>("2560x1080",60,0,"hevc"),listOf(s.exactResolution,s.fps,s.bitrateMbps,s.codec))
 }
}
