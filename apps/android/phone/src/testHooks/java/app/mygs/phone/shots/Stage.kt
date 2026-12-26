package app.mygs.phone.shots

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import android.graphics.Typeface
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.PixelCopy
import android.view.View
import android.view.ViewGroup
import android.view.Window
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.node.RootForTest
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getAllSemanticsNodes
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.text.TextLayoutResult
import androidx.lifecycle.lifecycleScope
import app.mygs.core.group.GroupController
import app.mygs.core.group.GroupNative
import app.mygs.core.hosts.PairedHost
import app.mygs.core.join.AttachNative
import app.mygs.core.library.Filters
import app.mygs.core.library.HostView
import app.mygs.core.library.LibraryModel
import app.mygs.core.library.NowPlaying
import app.mygs.core.library.libraryFilters
import app.mygs.core.settings.ClientSettings
import app.mygs.core.settings.GameStreamSettings
import app.mygs.core.settings.HostGameValues
import app.mygs.core.virtual.VirtualControllers
import app.mygs.phone.PhoneActivity
import app.mygs.phone.PhoneApp
import app.mygs.phone.PhoneRoot
import app.mygs.phone.devices.JoinPlayer
import app.mygs.phone.play.PhonePlayer
import app.mygs.receiver.FeatureResponse
import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticRouter
import app.mygs.ui.Strings
import app.mygs.ui.ArtCache
import app.mygs.ui.HomeGradient
import app.mygs.ui.LanguageRoot
import app.mygs.ui.LocalPadMonitor
import app.mygs.ui.Sounds
import app.mygs.ui.tr
import org.json.JSONArray
import org.json.JSONObject
import org.robolectric.Robolectric
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.android.controller.ActivityController
import org.robolectric.annotation.Implementation
import org.robolectric.annotation.Implements
import org.robolectric.shadows.ShadowChoreographer
import org.robolectric.shadows.ShadowSystemClock
import java.io.File
import java.time.Duration
import app.mygs.core.updates.ClientUpdates
import app.mygs.phone.R
import app.mygs.core.library.HostStatus
import app.mygs.phone.Route
import app.mygs.receiver.HapticPattern

/** What the made-up hosts and the made-up group say in one picture. */
class World(
 val hosts:List<HostView>,
 val now:List<NowPlaying>?=null,
 val asks:List<JSONObject> = emptyList(),
 val events:String="""{"items":[]}""",
 val page:String?=null,
 val roster:String?=null,
 /** The controllers attached to the first host. */
 val pads:String?=null,
 val group:String=Made.ALONE,
 val nearby:String="""{"rows":[]}""",
 val extensions:String="""{"extensions":[]}""",
)

/** One frame of the screen, in milliseconds. */
private const val FRAME=16L
/**
 * Runs what is due on the main thread for [ms] of its clock, with real time between for the threads beside it. One task
 * at a time up to that moment: `idleFor` waits for a page that always moves to come to rest, which it never does.
 * Compose lays a changed screen out as it is drawn, and nothing draws these windows, so each frame does it here.
 */
internal fun settle(ms:Long=1200,steps:Int=8){repeat(steps){
 Thread.sleep(15)
 val main=shadowOf(Looper.getMainLooper());val end=SystemClock.uptimeMillis()+ms/steps
 var left=20_000;var frame=0L
 while(true){
  val next=main.nextScheduledTaskTime.toMillis()
  if(next==0L||next>end||SystemClock.uptimeMillis()>end)break
  check(left-->0){"the main thread never gets to $end; now ${SystemClock.uptimeMillis()}, next $next"}
  advance(next);main.runOneTask()
  if(SystemClock.uptimeMillis()>=frame+FRAME){frame=SystemClock.uptimeMillis();layOut()}
 }
 advance(end);layOut()
 crash?.let{throw it}
}}
/** [settle] for what waits by a real clock: the app's `delay` runs on one, which [settle]'s own does not move. */
internal fun rest(ms:Long=400){repeat((ms/20).toInt()){Thread.sleep(20);settle(20,1)}}
/** What a screen threw while it drew itself: a coroutine hands it to its thread and the screen just stops changing. */
private var crash:Throwable?=null
/** The made-up activities are on the device's screen, as real ones are; Robolectric's own says it is on none. */
private fun <T:Activity> ActivityController<T>.onScreen()=apply{
 val base=generateSequence<Context>(get()){(it as? ContextWrapper)?.baseContext}.last()
 base.javaClass.getDeclaredField("mContextType").apply{isAccessible=true}.setInt(base,base.javaClass.getDeclaredField("CONTEXT_TYPE_ACTIVITY").apply{isAccessible=true}.getInt(null))
}
private fun advance(to:Long){val by=to-SystemClock.uptimeMillis();if(by>0)ShadowSystemClock.advanceBy(Duration.ofMillis(by))}

/** State the pictures set from outside a screen reaches it now, as Compose's own test clock does each frame, not when something else next changes. */
private fun layOut(){Snapshot.sendApplyNotifications();windows().flatMap(::roots).forEach{it.measureAndLayoutForTest()}}
internal fun roots(v:View):List<RootForTest> = listOfNotNull(v as? RootForTest)+((v as? ViewGroup)?.let{g->(0 until g.childCount).flatMap{roots(g.getChildAt(it))}}?:emptyList())

/** Every window of the app, bottom first. */
internal fun windows():List<View>{
 val global=Class.forName("android.view.WindowManagerGlobal").getMethod("getInstance").invoke(null)
 @Suppress("UNCHECKED_CAST") return (global.javaClass.getDeclaredField("mViews").apply{isAccessible=true}.get(global) as List<View>).toList()
}

/** Sets a `by mutableStateOf` property whose setter is not public. */
internal fun Any.force(name:String,value:Any?){
 var c:Class<*>?=javaClass
 while(c!=null){
  c.declaredFields.firstOrNull{it.name=="$name\$delegate"}?.let{f->
   f.isAccessible=true
   @Suppress("UNCHECKED_CAST") (f.get(this) as MutableState<Any?>).value=value
   return
  }
  c=c.superclass
 }
 error("no state $name")
}

/** One running app over [world], drawn by its own screens; no device, no network. */
class Stage(val app:PhoneApp,val activity:ComponentActivity,private val life:ActivityController<ComponentActivity>,val asked:MutableList<String>){
 /** What the top window that has any shows, as an accessibility service reads it. */
 private fun nodes(merged:Boolean):List<SemanticsNode> = windows().flatMap(::roots).flatMap{it.semanticsOwner.getAllSemanticsNodes(merged)}
 private fun SemanticsNode.words()=config.getOrNull(SemanticsProperties.Text).orEmpty().map{it.text}+config.getOrNull(SemanticsProperties.ContentDescription).orEmpty()

 /** A tap on what says [label]; the last one drawn, so a dialog's comes before the page's. */
 fun tap(label:String,settle:Long=1200){
  val said=setOf(label,tr(label))
  val there=nodes(true).filter{n->n.words().any{it in said}}
  // A panel's tabs take a finger only: they have a name and no click of their own.
  val hit=there.lastOrNull{it.config.getOrNull(SemanticsActions.OnClick)!=null}?:there.lastOrNull{it.config.getOrNull(SemanticsProperties.ContentDescription)!=null}?:there.lastOrNull()
   ?:error("nothing to tap says \"$label\"; there is ${nodes(true).filter{it.config.getOrNull(SemanticsActions.OnClick)!=null}.flatMap{it.words()}.distinct().take(60)}; windows ${windows().map{w->"${w.javaClass.simpleName} ${w.width}x${w.height} roots ${roots(w).map{it.semanticsOwner.getAllSemanticsNodes(false).size}}"}}, page ${app.nav.top}")
  val click=hit.config.getOrNull(SemanticsActions.OnClick)?.action
  if(click!=null)click() else{
   // A finger scrolls to what is not wholly in sight.
   generateSequence(hit.parent){it.parent}.firstOrNull{it.config.getOrNull(SemanticsProperties.VerticalScrollAxisRange)!=null}?.let{list->
    val top=hit.positionInRoot.y;val box=list.boundsInRoot
    val by=when{top<box.top->top-box.top;top+hit.size.height>box.bottom->top+hit.size.height-box.bottom;else->0f}
    if(by!=0f){list.config.getOrNull(SemanticsActions.ScrollBy)?.action?.invoke(0f,by);settle(400,4)}
   }
   // A row of tabs is swiped sideways the same way.
   generateSequence(hit.parent){it.parent}.firstOrNull{it.config.getOrNull(SemanticsProperties.HorizontalScrollAxisRange)!=null}?.let{row->
    val left=hit.positionInRoot.x;val box=row.boundsInRoot
    val by=when{left<box.left->left-box.left;left+hit.size.width>box.right->left+hit.size.width-box.right;else->0f}
    if(by!=0f){row.config.getOrNull(SemanticsActions.ScrollBy)?.action?.invoke(if(Strings.rightToLeft)-by else by,0f);settle(400,4)}
   }
   // Where it comes to rest: a panel still sliding in is somewhere else, and a touch beside it closes it.
   var rest=hit.boundsInRoot;var still=0
   for(i in 0 until 100){settle(FRAME*2,1);val b=hit.boundsInRoot;still=if(b==rest&&b.width>=hit.size.width&&b.height>=hit.size.height)still+1 else 0;rest=b;if(still==5)break}
   check(still==5){"no finger reaches \"$label\": $rest of ${hit.size} is on the screen"}
   val at=rest.center;val from=SystemClock.uptimeMillis()
   for(action in listOf(MotionEvent.ACTION_DOWN,MotionEvent.ACTION_UP)){
    (hit.root as View).dispatchTouchEvent(MotionEvent.obtain(from,SystemClock.uptimeMillis(),action,at.x,at.y,0).apply{source=android.view.InputDevice.SOURCE_TOUCHSCREEN})
    settle(FRAME*2,1)
   }
  }
  settle(settle)
 }
 fun shows(label:String)=nodes(true).any{setOf(label,tr(label)).any(it.words()::contains)}
 /** Turns the phone: the app hears it as a change of the screen, as on a real one. */
 fun turn(upright:Boolean){
  val c=android.content.res.Configuration(activity.resources.configuration).apply{val (s,l)=listOf(screenWidthDp,screenHeightDp).sorted();screenWidthDp=if(upright)s else l;screenHeightDp=if(upright)l else s
   orientation=if(upright)android.content.res.Configuration.ORIENTATION_PORTRAIT else android.content.res.Configuration.ORIENTATION_LANDSCAPE}
  windows().forEach{it.dispatchConfigurationChanged(c)};settle()
 }
 /** Swipes the pages on by one, towards the end (to the left; to the right in Arabic). */
 fun swipeOn(){
  val view=windows().last() as View;val w=view.width.toFloat();val y=view.height*0.6f;val from=SystemClock.uptimeMillis()
  val (a,b)=if(Strings.rightToLeft)w*0.15f to w*0.85f else w*0.85f to w*0.15f
  fun send(action:Int,x:Float)=view.dispatchTouchEvent(MotionEvent.obtain(from,SystemClock.uptimeMillis(),action,x,y,0).apply{source=android.view.InputDevice.SOURCE_TOUCHSCREEN})
  send(MotionEvent.ACTION_DOWN,a);for(i in 1..8){settle(FRAME,1);send(MotionEvent.ACTION_MOVE,a+(b-a)*i/8)};settle(FRAME,1);send(MotionEvent.ACTION_UP,b);settle(1200)
 }
 /** Scrolls every list down by [px]. */
 fun scroll(px:Float=100_000f){
  nodes(false).filter{it.config.getOrNull(SemanticsProperties.VerticalScrollAxisRange)!=null}.forEach{it.config.getOrNull(SemanticsActions.ScrollBy)?.action?.invoke(0f,px)}
  settle()
 }
 /** A controller's button, to the window on top. */
 fun press(vararg codes:Int,settle:Long=500){for(code in codes){
  val top=windows().last()
  for(action in listOf(KeyEvent.ACTION_DOWN,KeyEvent.ACTION_UP))top.dispatchKeyEvent(KeyEvent(0,0,action,code,0,0,-1,0,0,android.view.InputDevice.SOURCE_GAMEPAD))
  settle(settle)
 }}
 /** The app's updater without a network: [version] found, [note] beside the button. */
 fun updates(version:String?,note:String?,working:Boolean,percent:Int=0,session:Int?=null){
  val updates=ClientUpdates(activity,activity.lifecycleScope,app.model,app.settings,null){false}
  fun part(name:String)=Class.forName("app.mygs.core.updates.$name").declaredConstructors.first{it.parameterCount in 1..3}.apply{isAccessible=true}
  if(version!=null)updates.force("published",part("ClientUpdates\$OnlineOffer").newInstance(part("ReleaseFile").newInstance(version,"","")))
  updates.force("status",note);updates.force("working",working);updates.force("percent",percent);updates.force("sessionId",session)
  app.updates=updates
 }
 /** Texts that do not fit where they are, and things to touch lower or narrower than 40 dp. */
 fun faults():List<String>{
  val d=activity.resources.displayMetrics.density
  val cut=nodes(false).mapNotNull{n->
   val out=mutableListOf<TextLayoutResult>()
   n.config.getOrNull(SemanticsActions.GetTextLayoutResult)?.action?.invoke(out)
   val t=out.firstOrNull()?:return@mapNotNull null
   val ends=(0 until t.lineCount).any{t.isLineEllipsized(it)}
   if(ends||t.didOverflowWidth||t.multiParagraph.height-t.size.height>2*d)"cut off: \"${t.layoutInput.text.text.take(120).replace("\n"," / ")}\"" else null
  }
  val small=nodes(true).filter{it.config.getOrNull(SemanticsActions.OnClick)!=null&&it.size.height>0&&(it.size.height/d<40||it.size.width/d<40)}
   .map{"small to touch: \"${it.words().joinToString(" ").take(60)}\" ${(it.size.width/d).toInt()} x ${(it.size.height/d).toInt()} dp"}
  return (cut+small).distinct()
 }
 fun bitmap():Bitmap{
  val width=activity.window.decorView.width;val height=activity.window.decorView.height
  val bitmap=Bitmap.createBitmap(width,height,Bitmap.Config.ARGB_8888);val canvas=Canvas(bitmap)
  windows().forEach{v->
   val p=v.layoutParams as? WindowManager.LayoutParams
   if(p!=null&&p.flags and WindowManager.LayoutParams.FLAG_DIM_BEHIND!=0)canvas.drawColor(((p.dimAmount*255).toInt() shl 24))
   canvas.save();canvas.translate(((width-v.width)/2).toFloat(),((height-v.height)/2).toFloat());v.draw(canvas);canvas.restore()
  }
  return bitmap
 }
 fun close(){life.pause().stop().destroy();settle(200,4)}

 companion object {
  private var count=0
  fun open(world:World,size:String,language:String,pad:Boolean=false,motion:Boolean=false,settings:(ClientSettings)->Unit={}):Stage{
   RuntimeEnvironment.setQualifiers(size)
   ShadowChoreographer.setFrameDelay(Duration.ofMillis(FRAME))
   androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().setInTouchMode(!pad)
   libraryFilters=Filters()
   crash=null;Thread.currentThread().setUncaughtExceptionHandler{_,e->crash=crash?:e}
   val life=Robolectric.buildActivity(ComponentActivity::class.java).onScreen()
   life.get().setTheme(R.style.Phone)
   val activity=life.setup().get()
   // The background is kept in graphics memory, which these pictures cannot read: a plain copy of it.
   HomeGradient::class.java.getDeclaredField("made").apply{isAccessible=true}.set(null,HomeGradient.get(activity).asAndroidBitmap().copy(Bitmap.Config.ARGB_8888,false).asImageBitmap())
   // Each picture starts from an app that was never used.
   val file="shot${count++}"
   val prefs=activity.getSharedPreferences(file,Context.MODE_PRIVATE)
   val client=ClientSettings(prefs).apply{changeLanguage(language);changeSounds(false);changeReducedMotion(!motion)};settings(client)
   val post:(()->Unit)->Unit={Handler(Looper.getMainLooper()).post(it)}
   val asked=mutableListOf<String>()
   val games=world.hosts.flatMap{it.games}.associateBy{it.id}
   val model=LibraryModel({world.hosts.map{it.host}},{it()},post,call={host,request->
    val r=JSONObject(request);val path=r.getString("path")
    synchronized(asked){asked+="${r.getString("method")} $path"}
    // The "picture" is what to paint: the machine that draws these has no decoder for a real one ([painted]).
    val art=if(path.startsWith("/mygs/v1/art/"))path.removePrefix("/mygs/v1/art/").split('/').let{(id,kind)->games[id]?.let{Made.art(it,kind)}}?.toByteArray() else null
    val first=host.id==world.hosts.first().host.id
    val text=when{
     path.startsWith("/mygs/v1/asks")&&r.getString("method")=="GET"->JSONObject().put("asks",JSONArray(if(first)world.asks else emptyList<JSONObject>())).toString()
     path.startsWith("/mygs/v1/notifications")->if(first)world.events else """{"items":[]}"""
     path=="/mygs/v1/controllers"->world.pads?.takeIf{first}
     path=="/mygs/v1/controller-session"->world.roster?.takeIf{first}
     path=="/mygs/v1/extensions"->if(first)world.extensions else """{"extensions":[]}"""
     path.endsWith("/page")->world.page
     else->null
    }
    val body=art?:text?.toByteArray()
    val header=JSONObject().put("request_id",r.getLong("request_id")).put("status",if(body==null)404 else 200).put("length",body?.size?:0)
     .put("content_type",if(art!=null)"image/png" else "application/json").put("etag",JSONObject.NULL)
    FeatureResponse.decode((header.toString()+"\n").toByteArray()+(body?:ByteArray(0)),r.getLong("request_id"))
   },clientSettings=client)
   model.preview(world.hosts);world.now?.let(model::previewNowPlaying)
   world.hosts.forEach{if(it.status==HostStatus.ONLINE)model.lastContact[it.host.id]=System.currentTimeMillis()}
   val group=GroupController(MadeGroup(world.group,world.nearby),activity.filesDir.absolutePath,"Pixel","phone",{post{it.run()}},java.util.concurrent.Executor{it.run()},{},null)
   group.refresh()
   val router=HapticRouter(Quiet()){0L}
   val own=GameStreamSettings(activity.getSharedPreferences("$file-g",Context.MODE_PRIVATE),prefs)
   val app=PhoneApp(model,group,client,VirtualControllers(activity.getSharedPreferences("$file-v",Context.MODE_PRIVATE)),ArtCache(activity,model,ArtCache.phoneBytes(activity)).apply(::painted),
    PhonePlayer(router,{JSONObject()},"shots"),Sounds(activity).apply{enabled=false},LocalPadMonitor(),post,{},joiner=JoinPlayer(router,"shots",{_,_->MadeAttach()},{emptyList()}),games=own,
    hostValues=HostGameValues(own,{_,_,_,_->null},{},{60},post))
   if(pad)app.padFamily="generic"
   // The in-game panel keeps its handle's place with the phone's own activity; this one is never started.
   val phone=Robolectric.buildActivity(PhoneActivity::class.java).onScreen().get()
   activity.setContent{LanguageRoot(language){
    val top=app.nav.top
    if(top==Route.Playing)CompositionLocalProvider(LocalContext provides phone){PhoneRoot(app)} else PhoneRoot(app)
   }}
   settle(1600,14)
   return Stage(app,activity,life,asked)
  }
 }
}

private class Quiet:HapticActuator{
 override val available=false;override val amplitudeControl=false
 override fun play(pattern:HapticPattern){}
 override fun cancel(){}
}
/** Says it joined and seats the controller. */
private class MadeAttach:AttachNative{
 private val events=ArrayDeque(listOf("""{"event":"joined"}"""))
 override fun command(json:String){if("arrive" in json)events+="""{"event":"reply","command":"arrive","ok":true,"admitted":[]}"""}
 override fun input(json:String){}
 override fun poll()=events.removeFirstOrNull()
 override fun close(){}
}
private class MadeGroup(private val status:String,private val nearby:String):GroupNative{
 override fun init(dir:String,name:String,kind:String)="";override fun wait(dir:String,seen:Long,timeoutMs:Long)=status;override fun nearby(dir:String)=nearby
 override fun ask(dir:String,target:String)="{}";override fun cancel(dir:String,request:String)=true;override fun decide(dir:String,request:String,pick:Int,groupName:String?)="{}"
 override fun leave(dir:String)="{}";override fun remove(dir:String,device:String)="{}";override fun renameGroup(dir:String,name:String)="{}";override fun renameDevice(dir:String,name:String)="{}"
 override fun listenStart(dir:String,port:Int)=true;override fun listenStop(){}
}

/** Copies a window as it draws, on the main thread: Robolectric's own draws it on the thread that asks. */
@Implements(PixelCopy::class)
internal class PageCopy{
 companion object{
  @JvmStatic @Implementation fun request(source:Window,dest:Bitmap,done:PixelCopy.OnPixelCopyFinishedListener,on:Handler){on.post{
   val v=source.decorView;val c=Canvas(dest);c.scale(dest.width/v.width.toFloat(),dest.height/v.height.toFloat());v.draw(c)
   done.onPixelCopyFinished(PixelCopy.SUCCESS)
  }}
 }
}

/** Lets [art] paint what [Made.art] says in place of decoding a file. */
private fun painted(art:ArtCache){
 val paint:(File,Int)->ImageBitmap?={file,_->file.readText().split('\n',limit=3).let{(kind,seed,name)->drawArt(name,seed.toInt(),kind).asImageBitmap()}}
 ArtCache::class.java.getDeclaredField("decoder").apply{isAccessible=true}.set(art,paint)
}
/** Art drawn from a game's name: its own colours, some shapes, and the name on its cover and logo. */
internal fun drawArt(name:String,seed:Int,kind:String):Bitmap{
 val (w,h)=when(kind){"cover","thumb"->if(name.startsWith("Square"))450 to 450 else if(name.startsWith("Wide"))460 to 215 else if(name.startsWith("Three"))450 to 600 else 300 to 450;"logo","mark"->640 to 220;"title"->736 to 316;else->960 to 540}
 Invented.named(name)?.let{return it.art(when(kind){"cover","thumb"->"cover";"logo","mark","title"->"logo";else->"back"},if(kind=="cover")600 else w,if(kind=="cover")900 else h,if(kind=="title")48 else 0)}
 val b=Bitmap.createBitmap(w,h,Bitmap.Config.ARGB_8888);val c=Canvas(b);val p=Paint(Paint.ANTI_ALIAS_FLAG)
 val hue=(seed*47%360).toFloat()
 if(kind!="logo"&&kind!="mark"&&kind!="title"){
  p.shader=LinearGradient(0f,0f,w.toFloat(),h.toFloat(),Color.HSVToColor(floatArrayOf(hue,0.65f,0.75f)),Color.HSVToColor(floatArrayOf((hue+50)%360,0.75f,0.25f)),Shader.TileMode.CLAMP)
  c.drawRect(0f,0f,w.toFloat(),h.toFloat(),p);p.shader=null
  // The hardest ground for a mark: nearly white.
  if(name.startsWith("White"))c.drawColor(Color.rgb(246,246,244)) else if(name.startsWith("Dark"))c.drawColor(Color.rgb(24,20,28))
  else for(i in 0..5){p.color=Color.HSVToColor(70,floatArrayOf((hue+i*25)%360,0.5f,1f));c.drawCircle((seed*37+i*171)%w.toFloat(),(seed*53+i*97)%h.toFloat(),w*(0.08f+0.05f*(i%3)),p)}
 }
 if(kind!="background"&&kind!="backdrop"){
  p.color=if(name.startsWith("White")&&kind=="cover")Color.GRAY else Color.WHITE;p.typeface=Typeface.DEFAULT_BOLD;p.textAlign=Paint.Align.CENTER;p.textSize=if(h==220||h==316)72f else 40f
  val lines=name.split(' ').fold(mutableListOf("")){l,word->if(l.last().isNotEmpty()&&p.measureText("${l.last()} $word")>w*0.9f)l+=word else l[l.size-1]="${l.last()} $word".trim();l}.take(3)
  lines.forEachIndexed{i,t->c.drawText(t,w/2f,h/2f+(i-(lines.size-1)/2f)*p.textSize*1.15f+p.textSize/3,p)}
 }
 return b
}

internal fun Bitmap.save(file:File){file.parentFile!!.mkdirs();file.outputStream().use{compress(Bitmap.CompressFormat.PNG,100,it)};recycle()}
