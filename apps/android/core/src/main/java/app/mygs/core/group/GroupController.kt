package app.mygs.core.group

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject
import java.util.concurrent.Executor
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

/**
 * This device in the group: runs the native group calls off the main thread and feeds their
 * results to [reduce]. While the app is in the foreground ([onForeground]) the device listens and
 * announces, and a watch follows the native status; in the background nothing listens, its own
 * ask ends and an invite shown here closes.
 */
class GroupController(
 private val native:GroupNative,
 private val dir:String,
 private val name:String,
 private val kind:String,
 private val ui:Executor,
 /** One worker, so calls keep their order (init before listen). */
 private val work:Executor=Executors.newSingleThreadExecutor(),
 /** Runs the status watch while in the foreground; tests pass one that drops it. */
 private val watch:Executor=Executor{Thread(it,"mygs-group-watch").apply{isDaemon=true}.start()},
 /** Counts down an ask or a request; null for none (tests send [Event.Tick] themselves). */
 private val ticker:ScheduledExecutorService?=Executors.newSingleThreadScheduledExecutor(),
 /** Keeps this device's name for the next start (the group keeps it only while in one). */
 private val saveName:(String)->Unit={},
) {
 var screen by mutableStateOf<Screen>(Screen.Alone());private set
 var status by mutableStateOf<GroupStatus?>(null);private set
 /** Counts this device's own asks: a page that hid a refusal shows the next one, also when it is the same. */
 var asked by mutableIntStateOf(0);private set
 /** Told each new status on the UI thread (the library reads its hosts from it). */
 var onStatus:((GroupStatus)->Unit)?=null
 @Volatile private var foreground=false
 /** The watch that counts: one from before a quick switch away and back ends at its next answer. */
 @Volatile private var watching=0
 /** Requests closed with Back: left to another member or expiry, not shown again here. */
 private val dismissed=mutableSetOf<String>()
 private var tick:ScheduledFuture<*>?=null

 /** Open this device (its key is made once) and read its group. */
 fun start(){work.execute{apply(native.init(dir,name,kind))}}

 /** The status, read at once when none has arrived yet: the library's kept rows need the hosts at start. Blocking. */
 fun current():GroupStatus? = status?:runCatching{parseStatus(native.init(dir,name,kind))}.getOrNull()

 /** Read the status again now. */
 fun refresh(){work.execute{apply(native.wait(dir,-1,0))}}

 fun onForeground(){
  if(foreground)return
  foreground=true
  work.execute{native.listenStart(dir,DEFAULT_PORT)}
  val turn=++watching
  watch.execute{follow(turn)}
  nearby()
 }

 fun onBackground(){
  if(!foreground)return
  foreground=false
  work.execute{native.listenStop()}
  when(screen){
   is Screen.Invited->dispatch(Event.Dismissed)
   is Screen.Asking->dispatch(Event.Cancelled)
   else->{}
  }
 }

 /** Look for alone devices and groups nearby. */
 fun nearby(){work.execute{
  val rows=runCatching{parseNearby(native.nearby(dir))}.getOrDefault(emptyList())
  ui.execute{dispatch(Event.Nearby(rows))}
 }}

 /** Pair with or ask to join the nearby [target] (a member adds a device). */
 fun ask(target:String){
  asked++
  dispatch(Event.Asked)
  work.execute{
   val reply=runCatching{JSONObject(native.ask(dir,target))}.getOrNull()
   if(reply?.optBoolean("ok")==true)apply(native.wait(dir,-1,0))
   else ui.execute{dispatch(Event.Refused(code(reply)))}
  }
 }

 /** Test hook only: ask the device [device] at [address] as Ask on a nearby row does; the digits and approval are the normal ones. A member is not asked: [address] becomes its reach hint. */
 fun askAddress(address:String,device:String){work.execute{
  val reply=runCatching{JSONObject(native.askAddress(dir,address,device))}.getOrNull()
  android.util.Log.i("MygsGroup","test ask ${if(reply?.optBoolean("ok")!=true)"refused ${code(reply)}" else if(reply.optBoolean("hint"))"hint saved" else "sent"}")
  if(reply?.optBoolean("ok")==true)apply(native.wait(dir,-1,0))
  else ui.execute{dispatch(Event.Refused(code(reply)))}
 }}

 fun cancel(){
  val asking=screen as? Screen.Asking?:return
  dispatch(Event.Cancelled)
  work.execute{native.cancel(dir,asking.request)}
 }

 /** The owner's pick on the request shown, or Reject (null). [groupName] names a new group. */
 fun pick(value:Int?,groupName:String?=null){
  val request=when(val s=screen){is Screen.Approving->s.request;is Screen.Invited->s.request;else->return}
  dispatch(Event.Picked(value))
  work.execute{
   native.decide(dir,request,value?:-1,groupName?.trim()?.takeIf{it.isNotEmpty()})
   apply(native.wait(dir,-1,0))
  }
 }

 /** Back on the request dialog: it closes and the request stays for another member or expiry. The Removed notice closes for good. */
 fun dismiss(){
  if(screen==Screen.Removed){dispatch(Event.Dismissed);return nearby()}
  val request=when(val s=screen){is Screen.Approving->s.request;is Screen.Invited->s.request;else->return}
  dismissed+=request
  dispatch(Event.Dismissed)
 }

 fun leave()=change{native.leave(dir)}
 fun remove(device:String)=change{native.remove(dir,device)}
 fun renameGroup(name:String)=change{native.renameGroup(dir,name)}
 fun renameDevice(name:String){saveName(cleanDeviceName(name));change{native.renameDevice(dir,name)}}

 private fun change(call:()->String){work.execute{runCatching(call);apply(native.wait(dir,-1,0))}}

 /** Follow the native status while in the foreground. */
 private fun follow(turn:Int){
  var seen=-1L
  while(foreground&&turn==watching){
   val next=runCatching{parseStatus(native.wait(dir,seen,30_000))}.getOrNull()?:return
   // Only one status tells of a removal, whoever takes it.
   if(turn!=watching&&!next.removed)return
   seen=next.version
   publish(next)
  }
 }

 private fun apply(json:String){runCatching{parseStatus(json)}.getOrNull()?.let(::publish)}

 private fun publish(next:GroupStatus){ui.execute{
  status=next
  dispatch(Event.Status(next.copy(incoming=next.incoming.filter{it.request !in dismissed})))
  onStatus?.invoke(next)
 }}

 private fun dispatch(event:Event){
  screen=reduce(screen,event)
  val asking=screen is Screen.Asking||screen is Screen.Approving||screen is Screen.Invited
  if(asking&&tick==null)tick=ticker?.scheduleAtFixedRate({ui.execute{dispatch(Event.Tick)}},1,1,TimeUnit.SECONDS)
  if(!asking){tick?.cancel(false);tick=null}
 }

 private fun code(reply:JSONObject?)=reply?.optString("error")?.ifEmpty{null}?:reply?.optString("code")?.ifEmpty{null}?:"error"
}
