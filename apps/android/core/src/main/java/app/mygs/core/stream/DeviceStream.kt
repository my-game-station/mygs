package app.mygs.core.stream

import app.mygs.core.hosts.PairedHost
import app.mygs.receiver.Native
import org.json.JSONObject
import app.mygs.core.settings.ClientSettings

/** Calls are synchronous. Activities and panels call this on the IO dispatcher. */
object DeviceStream {
 fun get(host:PairedHost)=call(host,"device_stream_get")
 fun test(host:PairedHost)=call(host,"connection_test")
 fun supportsTest(reply:JSONObject?)=reply?.optBoolean("connection_test")==true
 /** A connection test's suggestion ([values]: the host's keys) saved as this device's own Settings; a part it does not name stays. */
 fun use(values:JSONObject,s:ClientSettings){
  parseResolution(values.optString("display.resolution"))?.let{(w,h)->
   if(ClientSettings.RESOLUTIONS.any{it.value==h}&&w==h*16/9)s.changeResolution(h) else s.changeExactResolution("${w}x$h")}
  values.optInt("display.fps").takeIf(ClientSettings::validFps)?.let(s::changeFps)
  values.optString("streaming.video_codec").takeIf{c->ClientSettings.CODECS.any{it.value==c}}?.let(s::changeCodec)
  if(values.has("streaming.bitrate"))values.optInt("streaming.bitrate",-1).takeIf{it in 0..360}?.let(s::changeBitrateMbps)
 }


 /** The values a host keeps for one device; it applies them over what the device asks for. */
 private val HOST_VALUES=listOf("display.resolution","display.fps","streaming.video_codec","streaming.bitrate","display.hdr")
 /**
  * This device's own values are the only ones, but a host still applies what it kept for the device
  * before: they are cleared on [host], once (a host that did not answer is asked again before the next Play).
  */
 fun forget(host:PairedHost,s:ClientSettings,send:(JSONObject)->JSONObject?={call(host,"device_stream_set",it)}){
  if(s.hostValuesCleared(host.id))return
  val values=JSONObject().apply{HOST_VALUES.forEach{put(it,JSONObject.NULL)}}
  if(send(values)?.optBoolean("ok")==true)s.noteHostValuesCleared(host.id)
 }

 private fun call(host:PairedHost,op:String,values:JSONObject?=null):JSONObject? = runCatching {
  val action=JSONObject().put("type",op)
  values?.let{action.put("values",it)}
  JSONObject(Native.deviceStream(host.address,host.certificate,action.toString()))
 }.getOrNull()
}
