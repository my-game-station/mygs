package app.mygs.ui

import android.app.Activity
import android.view.Display
import app.mygs.receiver.DecodeSupport
import app.mygs.receiver.PlayingDisplay
import app.mygs.receiver.ScreenMode
import app.mygs.receiver.StreamPreferences
import org.json.JSONObject
import app.mygs.core.settings.*
import app.mygs.core.stream.*

/** The Activity half of [StreamSetup]: this screen and what its decoders play. */
object PlayingDisplayProbe {
 @Suppress("DEPRECATION")
 private fun display(activity:Activity):Display?=if(android.os.Build.VERSION.SDK_INT>=30)activity.display else activity.windowManager.defaultDisplay
 /** [phone]: the frame rate follows the screen's refresh rates ([refreshRates]); the TV keeps its own list. */
 fun playingDisplay(activity:Activity,settings:ClientSettings,phone:Boolean=false,fps:Int?=null):JSONObject? {
  val d=display(activity)?:return null
  val rates=if(phone)PlayingDisplay.PHONE_RATES else PlayingDisplay.RATES
  val sup=runCatching{PlayingDisplay.support(activity,d,rates)}.getOrNull()
  // The TV rechecks the exact mode and rate a live change saved; the phone keeps its refresh-rate list.
  if(!phone)return runCatching{StreamSetup.savedPicture(settings,sup,d.refreshRate){prefs,size,fps->PlayingDisplay.probe(activity,d,prefs,size,fps,rates)}}.getOrNull()
  val prefs=StreamSetup.preferences(settings,StreamSetup.phoneSupport(sup,screen(d)),refreshRates(activity),hz=d.refreshRate)
   // A game continued from another device keeps the rate it runs at.
   .let{if(fps!=null)it.copy(maxFps=fps) else it}
  return runCatching{StreamSetup.follow(PlayingDisplay.probe(activity,d,prefs,phoneSize(activity,d,settings),null,rates),settings)}.getOrNull()
 }
 /** The phone's exact size: a typed one, else its screen less the camera cutout while Avoid cutout is on; null follows the screen. */
 private fun phoneSize(activity:Activity,d:Display,settings:ClientSettings):Pair<Int,Int>? =
  parseResolution(settings.exactResolution)?:if(settings.avoidCutout)runCatching{cutoutSize(activity,d)}.getOrNull() else null
 private fun cutoutSize(activity:Activity,d:Display):Pair<Int,Int>?{
  if(android.os.Build.VERSION.SDK_INT<28)return null
  val view=activity.window.decorView
  val c=view.rootWindowInsets?.displayCutout?:return null
  val full=screen(d)?:return null
  val cut=maxOf(c.safeInsetLeft+c.safeInsetRight,c.safeInsetTop+c.safeInsetBottom)
  // The insets are in the window's pixels, which can be fewer than the panel's.
  val scale=maxOf(full.first,full.second).toFloat()/maxOf(view.width,view.height,1)
  return ClientSettings.withoutCutout(full,Math.round(cut*scale))
 }
 /** Copies the device model, Android release and decoder report to the clipboard as JSON. */
 fun copyDeviceReport(activity:Activity){
  val report=JSONObject().put("device",listOfNotNull(android.os.Build.MANUFACTURER,android.os.Build.MODEL).joinToString(" "))
   .put("android",android.os.Build.VERSION.RELEASE).put("decoders",PlayingDisplay.decoderReportJson())
  val clipboard=activity.getSystemService(android.content.Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
  clipboard.setPrimaryClip(android.content.ClipData.newPlainText("MyGS device report",report.toString(2)))
 }
 /**
  * Fits the screen to a stream of [fps] on [surface]. With Match refresh rate on, the window asks for the mode
  * [PlayingDisplay.refreshMode] picks, and on Android 12 and later the surface may switch modes with a visible
  * blink; that non-seamless switch is asked for only with a picked mode or with reduction allowed, so the system
  * never lowers the rate on its own. Off, or with nothing to pick, it is the seamless hint alone. [fpsMillis] is
  * the exact rate x1000 of a stream at a fractional rate ([StreamFacts.fpsMillis]): the screen is asked for that rate, not the rounded one.
  */
 fun matchRefresh(activity:Activity,surface:android.view.Surface?,fps:Int,settings:ClientSettings,fpsMillis:Int?=null){
  val d=display(activity)
  val exact=fpsMillis?.takeIf{(it+999)/1000==fps}
  val id=if(!settings.matchRefresh||d==null)null else runCatching{
   PlayingDisplay.refreshMode(d.supportedModes.map{ScreenMode(it.modeId,it.physicalWidth,it.physicalHeight,it.refreshRate)},d.mode.modeId,fps,settings.refreshReduction,exact)
  }.getOrNull()
  android.util.Log.i("MygsPlayback","display_match refreshHz=${d?.refreshRate} streamFps=$fps streamMillis=${exact?:"none"} match=${settings.matchRefresh} mode=${id?:"kept"}")
  val forced=settings.matchRefresh&&(id!=null||settings.refreshReduction)
  val rate=exact?.div(1000f)?:fps.toFloat()
  if(android.os.Build.VERSION.SDK_INT>=30)surface?.takeIf{it.isValid}?.let{runCatching{
   if(forced&&android.os.Build.VERSION.SDK_INT>=31)it.setFrameRate(rate,android.view.Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,android.view.Surface.CHANGE_FRAME_RATE_ALWAYS)
   else it.setFrameRate(rate,android.view.Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE)
  }}
  if(id!=null)preferMode(activity,id)
 }
 /** Back to the screen's own mode when the stream leaves. */
 fun restoreRefresh(activity:Activity)=preferMode(activity,0)
 private fun preferMode(activity:Activity,id:Int){runCatching{activity.window.let{w->if(w.attributes.preferredDisplayModeId!=id)w.attributes=w.attributes.apply{preferredDisplayModeId=id}}}}
 /** The refresh rates this screen offers, in Hz. */
 fun refreshRates(activity:Activity):List<Float> =runCatching{display(activity)?.supportedModes?.map{it.refreshRate}.orEmpty()}.getOrDefault(emptyList())
 /** [phone]: decode rates include 90, as its screens run at 90 Hz, and sizes stop at its own screen; the TV keeps 120, 60 and 30. */
 fun support(activity:Activity,phone:Boolean=false):DecodeSupport?=display(activity)?.let{d->
  val sup=runCatching{PlayingDisplay.support(activity,d,if(phone)PlayingDisplay.PHONE_RATES else PlayingDisplay.RATES)}.getOrNull()
  if(phone)StreamSetup.phoneSupport(sup,screen(d)) else sup
 }
 /** The screen's largest mode, in pixels; null when the display does not say. */
 private fun screen(d:Display):Pair<Int,Int>?=runCatching{d.supportedModes.maxByOrNull{it.physicalWidth.toLong()*it.physicalHeight}?.let{it.physicalWidth to it.physicalHeight}}.getOrNull()
}
