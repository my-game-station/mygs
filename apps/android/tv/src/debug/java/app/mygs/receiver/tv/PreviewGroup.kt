package app.mygs.receiver.tv

import android.os.SystemClock
import app.mygs.core.group.GroupNative
import org.json.JSONArray
import org.json.JSONObject

/** The made-up group of [TvPreview], at the level of the native calls, so the real Devices page, cards and countdowns run. */
internal class PreviewGroup(private val scene:String):GroupNative{
 private class One(val id:String,val name:String,val kind:String,val online:Boolean,val address:String="")
 private val members=arrayListOf(One(PREVIEW_DEN,"Cedar","computer",true,"192.0.2.3:48200"),One(PREVIEW_DECK,"Maple","computer",true,"192.0.2.16:48200"),
  One("e".repeat(64),"Pocket phone","phone",true),One("f".repeat(64),"A television with a rather long name","tv",false))
  .apply{if(scene=="away")add(One(PREVIEW_BIRCH,"Birch","computer",false,"192.0.2.44:48200"))}
 private var grouped=scene !in setOf("alone","nobody","name","invited","asking","refused","removed")
 private var group=if(scene=="invited")"Cabin" else "Home"
 private var me="Living room TV"
 private var incoming:JSONObject?=when(scene){
  "join","name"->request("Pocket phone","phone")
  "invited"->request("Cedar","computer").put("group","Cabin")
  else->null
 }
 private var outgoing:JSONObject?=when(scene){
  "asking"->asking("Cedar")
  "refused"->asking("Cedar").put("refused","busy")
  else->null
 }
 private var removed=false
 @Volatile private var version=1L

 private fun request(name:String,kind:String)=JSONObject().put("request","r1").put("name",name).put("kind",kind).put("choices",JSONArray(listOf(17,42,88))).put("expires_in",100)
 private fun asking(to:String)=JSONObject().put("request","r2").put("digits",42).put("to",to).put("expires_in",110)
 @Synchronized private fun status(tell:Boolean=true):String{
  val o=JSONObject().put("me",JSONObject().put("id",ME).put("name",me).put("kind","tv")).put("version",version)
  val all=listOf(One(ME,me,"tv",true))+members
  // As the group gives them: a colour each once there are more than one of a kind.
  fun color(m:One)=all.filter{it.kind==m.kind}.let{same->if(same.size<2)JSONObject.NULL else listOf("#ff6b6b","#4c8dff","#ffc53d","#3ecf8e")[same.indexOf(m)%4]}
  if(grouped)o.put("group",JSONObject().put("id","g").put("name",group).put("members",JSONArray(all.map{m->
   JSONObject().put("id",m.id).put("name",m.name).put("kind",m.kind).put("online",m.online).put("this",m.id==ME).put("color",color(m)).put("certificate","01")
    .put("hints",JSONObject().put("addresses",JSONArray(listOf(m.address).filter{it.isNotEmpty()})).put("wake",JSONArray(listOf("00:00:5e:00:53:01"))))})))
  incoming?.let{o.put("incoming",JSONArray().put(it))}
  outgoing?.let{o.put("outgoing",it)}
  if(tell&&removed){removed=false;o.put("removed",true)}
  return o.toString()
 }
 @Synchronized private fun change(run:()->Unit):String{run();version++;return """{"ok":true}"""}
 /** Another member removed this TV. */
 fun remove(){change{grouped=false;removed=true}}

 override fun init(dir:String,name:String,kind:String)=status(tell=false)
 override fun wait(dir:String,seen:Long,timeoutMs:Long):String{
  val until=SystemClock.uptimeMillis()+timeoutMs
  while(seen>=version&&SystemClock.uptimeMillis()<until)Thread.sleep(100)
  return status()
 }
 override fun nearby(dir:String)=JSONObject().put("rows",JSONArray(if(scene=="nobody")emptyList<JSONObject>() else listOf(
  JSONObject().put("type","device").put("device_id","1".repeat(64)).put("name","Willow").put("kind","computer"),
  JSONObject().put("type","device").put("device_id","2".repeat(64)).put("name","The tablet that lives in the kitchen").put("kind","tablet"),
  JSONObject().put("type","group").put("group_id","g2").put("group_name","Cabin").put("devices",3)))).toString()
 override fun ask(dir:String,target:String)=change{outgoing=asking(when(target){"g2"->"Cabin";"1".repeat(64)->"Willow";else->"The tablet that lives in the kitchen"})}
 override fun cancel(dir:String,request:String):Boolean{change{outgoing=null};return true}
 override fun decide(dir:String,request:String,pick:Int,groupName:String?)=change{incoming=null;if(pick>=0&&!grouped){grouped=true;groupName?.let{group=it}}}
 override fun leave(dir:String)=change{grouped=false}
 override fun remove(dir:String,device:String)=change{members.removeAll{it.id==device}}
 override fun renameGroup(dir:String,name:String)=change{group=name}
 override fun renameDevice(dir:String,name:String)=change{me=name}
 override fun listenStart(dir:String,port:Int)=true
 override fun listenStop(){}
 private companion object{val ME="c".repeat(64)}
}
