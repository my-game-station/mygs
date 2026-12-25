package app.mygs.phone.questions

import android.app.Application
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Looper
import android.view.KeyEvent
import android.view.View
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import app.mygs.core.asks.AskToast
import app.mygs.core.group.GroupController
import app.mygs.core.group.GroupNative
import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.Game
import app.mygs.core.library.HostStatus
import app.mygs.core.library.HostView
import app.mygs.core.library.LibraryModel
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.GameStreamSettings
import app.mygs.core.settings.HostGameValues
import app.mygs.phone.PhoneApp
import app.mygs.phone.PhoneRoot
import app.mygs.phone.Route
import app.mygs.phone.devices.JoinPlayer
import app.mygs.phone.play.PhonePlayer
import app.mygs.receiver.FeatureResponse
import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticRouter
import app.mygs.ui.ArtCache
import app.mygs.ui.LanguageRoot
import app.mygs.ui.LocalPadMonitor
import app.mygs.ui.Sounds
import app.mygs.core.virtual.VirtualControllers
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File
import java.time.Duration
import app.mygs.receiver.HapticPattern
import app.mygs.phone.R

/**
 * Test hook (compiled only with -PmygsTestHooks=true): the phone's questions drawn to PNGs for review by
 * the app's own screens, with a host that answers from fixed text; no device.
 * `./gradlew :phone:testDebugUnitTest -PmygsTestHooks=true -PjoinShots=<dir> --tests '*QuestionShots*'`.
 */
@RunWith(org.robolectric.RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk=[35],application=Application::class)
class QuestionShots {
 private val dir=File(System.getProperty("joinShots")?:"build/question-shots")
 private val now=System.currentTimeMillis()
 private val GAME="a".repeat(64)

 private fun choice(id:String,label:String,role:String="normal",default:Boolean=false,locked:Boolean=false)=JSONObject().put("id",id).put("label",label).put("role",role).put("default",default).put("locked",locked)
 private fun ask(id:String,form:String?,mine:Boolean,title:String,choices:List<JSONObject>,body:String?=null,game:Pair<String,String>?=null,minutes:Int=0,items:JSONArray?=null)=
  JSONObject().put("id",id).put("revision",1).put("created",now-minutes*60_000L).put("hold",false).put("mine",mine).also{o->
   form?.let{o.put("present",it)};game?.let{o.put("game",it.first).put("game_title",it.second)}
   o.put("question",JSONObject().put("id",id).put("title",title).put("choices",JSONArray(choices)).also{q->body?.let{q.put("body",it)};items?.let{q.put("items",it)}})
  }
 private val hades=GAME to "Hades"
 private val usb=ask("usb","toast",false,"Tablet wants to use G29 Driving Force Racing Wheel",listOf(choice("deny","Deny","safe",true),choice("allow","Allow")))
 private val saves=ask("saves","window",true,"Remove saves too?",listOf(choice("keep","No","safe",true),choice("delete","Yes","danger")),game=hades,minutes=5)
 private val proton=ask("proton","toast_open",false,"Proton 9 is not installed",listOf(choice("default","Use default (Proton-CachyOS 11.0-20261015)","safe",true),choice("download","Download Proton 9",locked=true),choice("cancel","Cancel")),game=hades,minutes=12)
 private val pick=ask("pick","window",true,"What should the profile be called?",listOf(choice("ok","Create","safe",true),choice("no","Cancel")),
  items=JSONArray("""[{"id":"name","kind":"text","label":"Name","default":"Home","max_len":32},{"id":"cloud","kind":"switch","label":"Keep a copy on this device","default":true}]"""))
 private val long=ask("long","window",true,"Download the high resolution texture and voice files for this game before it starts for the first time on this device?",
  listOf(choice("a","Download everything now and start the game when it has finished"),choice("b","Start the game without them and ask me again next time I play","safe",true),choice("c","Never ask about these files again"),choice("d","Remove the game","danger")),
  "4.2 GB from the publisher. The licence of the publisher applies.",hades)
 private val usbAr=ask("usb","toast",false,"يريد Tablet استخدام G29 Driving Force Racing Wheel",listOf(choice("deny","رفض","safe",true),choice("allow","سماح")))
 private val savesAr=ask("saves","window",true,"إزالة ملفات الحفظ أيضًا؟",listOf(choice("keep","لا","safe",true),choice("delete","نعم","danger")),game=hades,minutes=5)
 private val events="""{"items":[{"id":"1","kind":"event","severity":"info","title":"Download finished: Portal 2","body":"","created":${now-1200000},"updated":${now-1200000},"count":1,"action":"open_job"},
  {"id":"2","kind":"event","severity":"warning","title":"Celeste could not update","body":"","created":${now-7200000},"updated":${now-7200000},"count":1,"action":"open_job"}]}"""

 private class NoGroup:GroupNative{
  override fun init(dir:String,name:String,kind:String)="";override fun wait(dir:String,seen:Long,timeoutMs:Long)=status;override fun nearby(dir:String)="{}"
  override fun ask(dir:String,target:String)="{}";override fun cancel(dir:String,request:String)=true;override fun decide(dir:String,request:String,pick:Int,groupName:String?)="{}"
  override fun leave(dir:String)="{}";override fun remove(dir:String,device:String)="{}";override fun renameGroup(dir:String,name:String)="{}";override fun renameDevice(dir:String,name:String)="{}"
  override fun listenStart(dir:String,port:Int)=true;override fun listenStop(){}
  val status="""{"me":{"id":"me","name":"Pixel","kind":"phone"},"group":{"id":"g","name":"Home","members":[]},"incoming":[{"request":"r","name":"studybook","kind":"computer","choices":[17,42,88],"expires_in":100}],"version":1}"""
 }
 private class Quiet:HapticActuator{
  override val available=false;override val amplitudeControl=false
  override fun play(pattern:HapticPattern){}
  override fun cancel(){}
 }

 private fun settle(ms:Long=1500){
  repeat(12){Thread.sleep(25);shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(ms/12))}
 }
 /** Every window of the app, bottom first, each dimming what is under it as Android does. */
 private fun shoot(file:String,width:Int,height:Int){
  val views=windows()
  val bitmap=Bitmap.createBitmap(width,height,Bitmap.Config.ARGB_8888);val canvas=Canvas(bitmap)
  views.forEach{v->
   val p=v.layoutParams as? WindowManager.LayoutParams
   if(p!=null&&p.flags and WindowManager.LayoutParams.FLAG_DIM_BEHIND!=0)canvas.drawColor(((p.dimAmount*255).toInt() shl 24))
   canvas.save();canvas.translate(((width-v.width)/2).toFloat(),((height-v.height)/2).toFloat());v.draw(canvas);canvas.restore()
  }
  dir.mkdirs();File(dir,file).outputStream().use{bitmap.compress(Bitmap.CompressFormat.PNG,100,it)}
 }

 /** A controller's button, to the window on top. */
 private fun press(code:Int){
  val top=windows().last()
  for(action in listOf(KeyEvent.ACTION_DOWN,KeyEvent.ACTION_UP))top.dispatchKeyEvent(KeyEvent(0,0,action,code,0,0,-1,0,0,android.view.InputDevice.SOURCE_GAMEPAD))
  settle(600)
 }
 private fun windows():List<View>{
  val global=Class.forName("android.view.WindowManagerGlobal").getMethod("getInstance").invoke(null)
  @Suppress("UNCHECKED_CAST") return (global.javaClass.getDeclaredField("mViews").apply{isAccessible=true}.get(global) as List<View>).toList()
 }
 private class Stage(val app:PhoneApp,val activity:ComponentActivity,val asked:MutableList<String>,val life:org.robolectric.android.controller.ActivityController<ComponentActivity>)
 /** Real time: Compose's delays do not follow the looper's clock. */
 private fun waitReal(ms:Long){val end=System.nanoTime()+ms*1_000_000;while(System.nanoTime()<end){Thread.sleep(100);shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(100))}}

 /** The app over [asks]: open since before it started, or [later] (just asked). */
 private fun on(asks:List<JSONObject>,later:Boolean=true,language:String="en",group:Boolean=false,file:String,events:String?=null,pad:Boolean=false,hosts:Int=1,act:(Stage)->Unit={}){
  RuntimeEnvironment.setQualifiers("w800dp-h360dp-xxhdpi")
  androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().setInTouchMode(!pad)
  val controller=Robolectric.buildActivity(ComponentActivity::class.java)
  controller.get().setTheme(R.style.Phone)
  val activity=controller.setup().get()
  val prefs=activity.getSharedPreferences(file,Context.MODE_PRIVATE)
  val settings=ClientSettings(prefs).apply{changeLanguage(language);changeSounds(false);changeReducedMotion(true)}
  val post:(()->Unit)->Unit={android.os.Handler(Looper.getMainLooper()).post(it)}
  var list=if(later)emptyList() else asks
  val asked=mutableListOf<String>()
  val host=PairedHost("den","GamingPc","192.0.2.1:9",ByteArray(0))
  val model=LibraryModel({listOf(host)},{it()},post,call={_,request->
   val r=JSONObject(request);val path=r.getString("path")
   synchronized(asked){asked+="${r.getString("method")} $path"}
   val body=when{path=="/mygs/v1/asks"->JSONObject().put("asks",JSONArray(list)).toString();path=="/mygs/v1/notifications"->events?:"""{"items":[]}""";path.endsWith("/answer")->"""{"done":"ok"}""";else->null}?.toByteArray()
   val header=JSONObject().put("request_id",r.getLong("request_id")).put("status",if(body==null)404 else 200).put("length",body?.size?:0).put("content_type","application/json").put("etag",JSONObject.NULL)
   FeatureResponse.decode((header.toString()+"\n").toByteArray()+(body?:ByteArray(0)),r.getLong("request_id"))
  },clientSettings=settings)
  model.preview(listOf(HostView(host,HostStatus.ONLINE,listOf("Hades" to GAME,"Portal 2" to "b".repeat(64),"Celeste" to "c".repeat(64),"Hollow Knight" to "d".repeat(64),"Stardew Valley" to "e".repeat(64)).map{(n,id)->
   Game("den",id,n,n,true,true,false,"steam",false,"1",store="steam",installCapabilities=listOf("uninstall"))},libraryKnown=true))+(1 until hosts).map{HostView(PairedHost("h$it","studybook","192.0.2.2:9",ByteArray(0)),HostStatus.ONLINE,libraryKnown=true)})
  val native=NoGroup()
  val direct=java.util.concurrent.Executor{it.run()}
  val controllerGroup=GroupController(native,activity.filesDir.absolutePath,"Pixel","phone",{post{it.run()}},direct,{},null)
  if(group)controllerGroup.refresh()
  val router=HapticRouter(Quiet()){0L}
  val games=GameStreamSettings(activity.getSharedPreferences("$file-g",Context.MODE_PRIVATE),prefs)
  val app=PhoneApp(model,controllerGroup,settings,VirtualControllers(activity),ArtCache(activity,model,ArtCache.phoneBytes(activity)),PhonePlayer(router,{JSONObject()},"shots"),Sounds(activity),LocalPadMonitor(),post,{},
   joiner=JoinPlayer(router,"shots"),games=games,hostValues=HostGameValues(games,{_,_,_,_->null},{},{60},post))
  activity.setContent{LanguageRoot(language){PhoneRoot(app)}}
  // Its first read is answered from the empty list before anything is asked.
  repeat(100){if(synchronized(asked){asked.size}<2){Thread.sleep(50);shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(10))}}
  settle()
  if(later&&asks.isNotEmpty()){list=asks;app.asks.refresh();settle()}
  act(Stage(app,activity,asked,controller));settle()
  shoot(file,activity.window.decorView.width,activity.window.decorView.height)
  // A live activity keeps its composition running into the next shot's.
  controller.pause().stop().destroy();settle(300)
 }

 // One test: Compose's main dispatcher outlives Robolectric's per-test looper, so a later test's effects never run.
 @Test fun shots(){
  on(listOf(saves),file="01-window.png"){assertEquals("toast ${it.app.asks.toast} open ${it.app.asks.open.size} asked ${it.asked}","saves",it.app.asks.window?.ask?.id)}
  on(listOf(saves,proton),later=false,file="02-window-three-answers.png"){it.app.asks.openWindow(it.app.asks.open.first{a->a.ask.id=="proton"})}
  on(listOf(usb),file="03-toast-answers.png"){assertTrue(it.app.asks.toast is AskToast.Question)}
  // Its ten seconds count only in front of the person.
  on(listOf(usb),file="03b-toast-over.png"){s->
   s.life.pause().stop();waitReal(TOAST_MS+2000);assertNotNull("hidden",s.app.asks.toast)
   s.life.start().resume();waitReal(TOAST_MS/2);assertNotNull("back, with its whole time",s.app.asks.toast)
   waitReal(TOAST_MS/2+2000);assertNull(s.app.asks.toast);assertEquals(1,s.app.asks.waiting)
  }
  on(listOf(proton),file="04-toast-open.png")
  on(emptyList(),file="05-bell-quiet.png")
  on(listOf(usb,saves,proton),later=false,file="06-notifications.png",events=events){it.app.asks.openList()}
  on(listOf(saves),later=false,file="07-notifications-events.png",events=events){it.app.asks.openList()}
  on(listOf(saves),later=false,file="08-game-page.png"){it.app.asks.toastLeft();it.app.go(Route.Game(it.app.model.titles.first{t->t.name=="Hades"}.key))}
  on(emptyList(),group=true,file="09-join-toast.png"){assertTrue(it.app.asks.toast is AskToast.Join)}
  on(emptyList(),group=true,file="10-join-numbers.png"){it.app.asks.openNumbers()}
  on(listOf(usb),pad=true,file="11-controller-toast.png"){it.app.padFamily="generic"}
  // Select opens the list with the newest question's default answer focused; B leaves it unanswered.
  on(listOf(usb,proton),pad=true,file="11b-controller-list.png",events=events){s->
   press(KeyEvent.KEYCODE_BUTTON_SELECT);assertTrue(s.app.asks.listed);assertNull(s.app.asks.toast)
   press(KeyEvent.KEYCODE_BUTTON_B);assertFalse(s.app.asks.listed);assertEquals(2,s.app.asks.waiting)
   press(KeyEvent.KEYCODE_BUTTON_SELECT);assertTrue(s.app.asks.listed)
   assertTrue(synchronized(s.asked){s.asked.none{it.startsWith("POST")}})
  }
  on(listOf(usb),pad=true,file="11c-controller-answered.png"){s->
   press(KeyEvent.KEYCODE_BUTTON_SELECT);press(KeyEvent.KEYCODE_BUTTON_A)
   assertEquals(1,synchronized(s.asked){s.asked.count{it=="POST /mygs/v1/asks/usb/answer"}})
  }
  on(listOf(saves),pad=true,file="11d-controller-window.png"){s->
   press(KeyEvent.KEYCODE_BUTTON_B);assertNull("B closes it unanswered",s.app.asks.window);assertEquals(1,s.app.asks.waiting)
   assertTrue(synchronized(s.asked){s.asked.none{it.startsWith("POST")}})
   s.app.asks.openWindow(s.app.asks.open.single());settle()
  }
  on(emptyList(),later=false,file="12-notifications-empty.png"){it.app.asks.openList()}
  on(listOf(long),file="13-longest-window.png")
  on(listOf(JSONObject(long.toString()).put("present","toast_open").put("mine",false)),file="14-longest-toast.png")
  on(listOf(pick),file="15-window-to-fill-in.png")
  on(listOf(usbAr),language="ar",file="16-arabic-toast.png")
  on(listOf(usbAr,savesAr),later=false,language="ar",file="17-arabic-notifications.png",events=events){it.app.asks.openList()}
  on(listOf(savesAr),language="ar",file="18-arabic-window.png")
  on(listOf(usb),hosts=2,file="20-search-open.png"){it.app.asks.toastLeft();it.app.searching=true}
  on(listOf(usbAr),hosts=2,language="ar",file="21-arabic-search-open.png"){it.app.asks.toastLeft();it.app.searching=true}
  on(emptyList(),group=true,file="19-devices-under-a-join-request.png"){it.app.go(Route.Devices);it.app.asks.toastLeft()}
 }
}
