package app.mygs.core.asks

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.panel.PageFeature
import app.mygs.core.panel.pageString
import org.json.JSONObject

/** Where a notice's one action goes on this device; null has none here. */
enum class NoticeOpens{DEVICES,TRY,UPDATE}

/** One host notification that is not a question (`GET /mygs/v1/notifications`). [needsYou] waits for the owner: it has no Dismiss. [ask]: it is a question's, drawn from the question itself. */
data class HostNotice(val hostId:String,val host:String,val id:String,val title:String,val body:String,val time:Long,
 val needsYou:Boolean,val severity:String,val opens:NoticeOpens?,val ask:String?=null,
 /** It is about a download or another job. */
 val job:Boolean=false,
 /** The action as its host names it, for an app with more places than [opens]. */
 val action:String?=null){val key get()="$hostId:$id"}

/** One host's reply; a malformed item is left out, a malformed reply is null. */
fun parseNotices(hostId:String,host:String,json:String?):List<HostNotice>? =runCatching{
 val items=JSONObject(json?:return null).getJSONArray("items")
 (0 until items.length()).mapNotNull{i->runCatching{
  val o=items.getJSONObject(i)
  // "<host> is playing <game>": the game's cover shows it instead.
  if(o.pageString("action")=="join_controllers")return@runCatching null
  val count=o.optInt("count",1)
  HostNotice(hostId,host,o.getString("id"),o.getString("title")+if(count>1)" ($count)" else "",o.optString("body"),
   o.optLong("updated",o.optLong("created")),o.optString("kind")=="needs_owner",o.optString("severity"),
   when(o.pageString("action")){"pair_request","group_join_offer"->NoticeOpens.DEVICES;"try_controller"->NoticeOpens.TRY;else->null},o.pageString("ask"),o.pageString("action")=="open_job",o.pageString("action"))
 }.getOrNull()}
}.getOrNull()

/** The online hosts' notifications, without their questions; UI thread, [call] on [submit]'s. */
class HostNotices(private val call:PageFeature,private val hosts:()->List<Pair<String,String>>,private val submit:(()->Unit)->Unit,private val post:(()->Unit)->Unit,
 /** A host's open questions are not the ones its last list named. */
 private val asksChanged:(String)->Unit={}){
 /** What needs the owner first, then newest first. */
 var items by mutableStateOf(emptyList<HostNotice>());private set
 private val served=HashMap<String,List<HostNotice>>()
 private val reading=HashSet<String>()
 private val etags=HashMap<String,String>()
 /** What this app says itself (a newer version of it), not a host. */
 private var own:HostNotice?=null
 fun say(n:HostNotice?){own=n;publish()}
 /** Dismissed here: gone at once, while its host still lists it. */
 private val gone=HashSet<String>()

 fun refresh(){
  val online=hosts()
  if(served.keys.retainAll(online.map{it.first}.toSet())){etags.keys.retainAll(served.keys);publish()}
  online.filter{reading.add(it.first)}.forEach{(id,name)->val etag=etags[id];submit{
   val reply=runCatching{call(id,"GET",PATH,null,etag)}.getOrNull()?.takeIf{it.status==200}
   val now=parseNotices(id,name,reply?.text)
   post{reading-=id;if(now!=null&&hosts().any{it.first==id}){
    val before=served.put(id,now)
    reply?.etag.let{if(it==null)etags.remove(id) else etags[id]=it}
    publish()
    // A first list that names a question counts too: it may be asked since the questions were read.
    if(questions(before.orEmpty())!=questions(now))asksChanged(id)
   }}
  }}
 }
 private fun questions(l:List<HostNotice>)=l.filter{it.ask!=null}.map{it.ask to it.time}.toSet()
 private fun publish(){
  val all=served.values.flatten()+listOfNotNull(own)
  gone.retainAll(all.map{it.key}.toSet())
  items=all.filter{it.ask==null&&it.key !in gone}.sortedWith(compareByDescending<HostNotice>{it.needsYou}.thenByDescending{it.time})
 }
 fun dismiss(n:HostNotice){
  if(n.needsYou)return
  if(n===own)return say(null)
  gone+=n.key;publish()
  submit{call(n.hostId,"POST","$PATH/${n.id}/dismiss",null,null)}
 }
 /** Clear all: every event; what needs the owner stays. */
 fun clear()=items.filter{!it.needsYou}.forEach(::dismiss)
 /** "Not using the controller": its host tries the next controller type. */
 fun tryNext(n:HostNotice)=submit{call(n.hostId,"POST","$PATH/${n.id}/try",null,null);post(::refresh)}
 private companion object{const val PATH="/mygs/v1/notifications"}
}
