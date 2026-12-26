package app.mygs.receiver.tv

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Handler
import android.os.Looper
import android.view.PixelCopy
import android.view.Window
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.MutableState
import androidx.lifecycle.lifecycleScope
import app.mygs.core.group.GroupController
import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.Game
import app.mygs.core.library.HostStatus
import app.mygs.core.library.HostView
import app.mygs.core.library.LibraryModel
import app.mygs.core.library.parseJobs
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.GameStreamSettings
import app.mygs.core.settings.HostGameValues
import app.mygs.core.updates.ClientUpdates
import app.mygs.receiver.BuildConfig
import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticPattern
import app.mygs.receiver.HapticRouter
import app.mygs.ui.ArtCache
import app.mygs.ui.LanguageRoot
import app.mygs.ui.LocalPadMonitor
import app.mygs.ui.Sounds
import org.json.JSONObject
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import java.io.File
import java.time.Duration

/** Test hook, as [JoinPanelShots]: a newer version of the app in the notice, on Downloads and in About, by the app's own screens. */
@RunWith(org.robolectric.RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk=[35],application=Application::class,qualifiers="w960dp-h540dp-xhdpi",shadows=[PageCopy::class])
class UpdateShots {
 private var count=0
 private fun Any.put(name:String,value:Any?){
  @Suppress("UNCHECKED_CAST") (javaClass.getDeclaredField("$name\$delegate").apply{isAccessible=true}.get(this) as MutableState<Any?>).value=value
 }
 private fun settle(){repeat(12){Thread.sleep(40);shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(150))}}

 private fun shot(name:String,language:String="en",jobs:Boolean=true,version:String?="0.60.0",status:String?=null,working:Boolean=false,act:TvApp.()->Unit){
  val controller=Robolectric.buildActivity(ComponentActivity::class.java)
  controller.get().setTheme(android.R.style.Theme_Material_NoActionBar_Fullscreen)
  val activity=controller.setup().get()
  // A TV has no touch mode: in it Compose leaves clickable items unfocusable.
  activity.window.decorView.requestFocusFromTouch()
  val post:(()->Unit)->Unit={Handler(Looper.getMainLooper()).post(it)}
  val prefs=activity.getSharedPreferences("shot${count++}",0)
  val settings=ClientSettings(prefs,tv=true).apply{changeLanguage(language);changeSounds(false);changeReducedMotion(true)}
  val host=PairedHost("den","Den","192.0.2.1:9",ByteArray(0),quiet=true)
  val games=listOf("Hollow Pines","Castle Quest").mapIndexed{i,n->Game("den","$i".repeat(64),n,n.lowercase(),true,true,false,"local",false)}
  val model=LibraryModel({listOf(host)},{it()},post,call={_,_->null},clientSettings=settings)
  model.preview(listOf(HostView(host,HostStatus.ONLINE,games,libraryKnown=true)))
  if(jobs)model.downloadJobs["den"]=parseJobs("""{"jobs":[{"id":"j1","kind":"install","category":"downloads","store":"local","title":"Hollow Pines","state":"running","status":"Downloading","fraction":0.6,"done":6000000000,"total":10000000000,"updated":1,"order":1}]}""")
  val ui=TvUi(Sounds(activity),settings,post)
  val quiet=object:HapticActuator{override val available=false;override val amplitudeControl=false;override fun play(pattern:HapticPattern){};override fun cancel(){}}
  val app=TvApp(ui,TvNav(),model,{ArtCache(activity,model)},{TvPlayer(HapticRouter(quiet){0L},{JSONObject()},{null})},
   GroupController(PreviewGroup("alone"),"","TV","tv",{post{it.run()}}),{_,_,_->},{},{emptyList()},LocalPadMonitor(),
   if(BuildConfig.LAUNCHER)HomeLists(activity).apply{put("apps",emptyList<HomeApp>());put("inputs",emptyList<HomeInput>())} else null,
   if(BuildConfig.LAUNCHER)LauncherReveal(cold=false) else null,"apps",{GameStreamSettings(prefs,prefs,tv=true)},{HostGameValues(it,{_,_,_,_->null},{},{60},post)})
  val updates=ClientUpdates(activity,activity.lifecycleScope,model,settings,null,TvNotices::update){false}
  fun part(of:String)=Class.forName("app.mygs.core.updates.$of").declaredConstructors.first{it.parameterCount in 1..3}.apply{isAccessible=true}
  if(version!=null)updates.put("published",part("ClientUpdates\$OnlineOffer").newInstance(part("ReleaseFile").newInstance(version,"","")))
  updates.put(if(version==null)"answer" else "status",status);updates.put("working",working)
  app.updates=updates;app.homePresented=true;app.snapshotReady=true
  activity.setContent{LanguageRoot(language){TvRoot(app)}}
  controller.windowFocusChanged(true)
  settle();app.act();settle()
  val view=activity.window.decorView
  val bitmap=Bitmap.createBitmap(view.width,view.height,Bitmap.Config.ARGB_8888);view.draw(Canvas(bitmap))
  File(System.getProperty("joinShots")?:"build/join-shots").apply{mkdirs()}.resolve("${if(BuildConfig.LAUNCHER)"launcher" else "tv"}-$name.png").outputStream().use{bitmap.compress(Bitmap.CompressFormat.PNG,100,it)}
  updates.close();TvNotices.items.value=emptyList()
  controller.pause().stop().destroy()
 }

 // One test: Compose's main dispatcher outlives Robolectric's per-test looper, so a later test's effects never run.
 @Test fun shots(){
  val downloads:TvApp.()->Unit={nav.home(Tab.DOWNLOADS)}
  val about:TvApp.()->Unit={nav.home(Tab.SETTINGS);nav.settingsTarget="about" to ""}
  shot("notice"){TvNotices.update("0.60.0")}
  shot("notice-list"){TvNotices.update("0.60.0");nav.noticesOpen=true}
  shot("downloads-ready",act=downloads)
  shot("downloads-loading",status="Downloading 42%",working=true,act=downloads)
  shot("downloads-failed",status="Update failed",act=downloads)
  shot("downloads-empty",jobs=false,act=downloads)
  shot("downloads-ar",language="ar",act=downloads)
  shot("about-update",act=about)
  shot("about-current",version=null,status="Up to date",act=about)
 }
}

/** Copies a window as it draws, on the main thread, as the phone's pictures do: Robolectric's own draws it on the thread that asks. */
@Implements(PixelCopy::class)
internal class PageCopy{
 companion object{
  @JvmStatic @Implementation fun request(source:Window,dest:Bitmap,done:PixelCopy.OnPixelCopyFinishedListener,on:Handler){Handler(Looper.getMainLooper()).post{
   val v=source.decorView;val c=Canvas(dest);c.scale(dest.width/v.width.toFloat(),dest.height/v.height.toFloat());v.draw(c)
   on.post{done.onPixelCopyFinished(PixelCopy.SUCCESS)}
  }}
 }
}
