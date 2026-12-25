package app.mygs.core.group

import app.mygs.core.hosts.PairedHost
import app.mygs.core.hosts.WakeInterface
import org.json.JSONArray
import org.json.JSONObject

/** This device: its id (the SHA-256 of its certificate), its name and kind. */
data class Me(val id:String,val name:String,val kind:String)

/** Where a member was seen: its last addresses, its Tailscale names and its network cards for Wake. */
data class Hints(val addresses:List<String> = emptyList(),val names:List<String> = emptyList(),val wake:List<String> = emptyList())

/** A device in the group. [self] is this device. [color] (ARGB) tells it from the others of its kind, the same on every device; null for the only one, or from an older library. */
class Member(val id:String,val name:String,val kind:String,val online:Boolean,val self:Boolean,val certificate:ByteArray,val hints:Hints,val color:Int?=null){
 override fun equals(other:Any?)=other is Member&&other.id==id&&other.name==name&&other.kind==kind&&other.online==online&&other.self==self&&other.hints==hints&&other.color==color
 override fun hashCode()=id.hashCode()
 override fun toString()="Member($name)"
}

/** "#rrggbb" as opaque ARGB; anything else is no colour. */
internal fun memberColor(text:String):Int? = text.takeIf{Regex("#[0-9a-fA-F]{6}").matches(it)}?.drop(1)?.toInt(16)?.or(0xFF shl 24)

data class GroupView(val id:String,val name:String,val members:List<Member>)

/** A join request shown here: someone asks to join (or, with [group], a member invites this device). */
data class Incoming(val request:String,val name:String,val kind:String,val choices:List<Int>,val expiresIn:Int,val group:String?=null)

/** This device's own ask or invite: the digits it shows, or why it was refused. */
data class Outgoing(val request:String,val digits:Int?,val to:String,val expiresIn:Int,val refused:String?,val waitSecs:Int?=null)

/** `group.status` from the native layer. [removed]: this device just learned it was removed. */
data class GroupStatus(val me:Me,val group:GroupView?,val incoming:List<Incoming>,val outgoing:Outgoing?,val version:Long=0,val removed:Boolean=false)

/** A row of Find devices: an alone device, or a group with how many devices announce it. */
data class NearbyRow(val id:String,val name:String,val group:Boolean,val kind:String="",val devices:Int=0)

private fun JSONArray?.strings(limit:Int)=(0 until minOf(this?.length()?:0,limit)).mapNotNull{this?.opt(it) as? String}

private fun hexBytes(hex:String):ByteArray? {
 if(hex.length%2!=0||!hex.all{it in '0'..'9'||it in 'a'..'f'})return null
 return ByteArray(hex.length/2){hex.substring(it*2,it*2+2).toInt(16).toByte()}
}

private fun JSONObject.int(key:String)=optInt(key,0).coerceAtLeast(0)

fun parseStatus(json:String):GroupStatus {
 val o=JSONObject(json)
 val me=o.getJSONObject("me").let{Me(it.getString("id"),it.optString("name"),it.optString("kind"))}
 val group=o.optJSONObject("group")?.let{g->
  val list=g.optJSONArray("members")
  val members=(0 until minOf(list?.length()?:0,32)).mapNotNull{i->
   val m=list!!.optJSONObject(i)?:return@mapNotNull null
   val hints=m.optJSONObject("hints")
   Member(m.getString("id"),m.optString("name"),m.optString("kind"),m.optBoolean("online"),m.optBoolean("this"),
    hexBytes(m.optString("certificate"))?:ByteArray(0),
    Hints((hints?.optJSONArray("addresses").strings(8)+hints?.optJSONArray("reported").strings(8)).distinct().filter{manualEndpoint(it)==it},hints?.optJSONArray("names").strings(8),hints?.optJSONArray("wake").strings(16)),memberColor(m.optString("color")))
  }
  GroupView(g.getString("id"),g.optString("name"),members.sortedWith(compareBy({!it.self},{it.name.lowercase()})))
 }
 val incomingList=o.optJSONArray("incoming")
 val incoming=(0 until minOf(incomingList?.length()?:0,16)).mapNotNull{i->
  val r=incomingList!!.optJSONObject(i)?:return@mapNotNull null
  val choices=r.optJSONArray("choices")?.let{c->(0 until c.length()).map{c.optInt(it)}}.orEmpty()
  if(choices.size!=3)return@mapNotNull null
  Incoming(r.getString("request"),r.optString("name"),r.optString("kind"),choices,r.int("expires_in"),r.optString("group").ifEmpty{null})
 }
 val outgoing=o.optJSONObject("outgoing")?.let{r->
  Outgoing(r.optString("request"),if(r.isNull("digits"))null else r.optInt("digits"),r.optString("to"),r.int("expires_in"),
   if(r.isNull("refused"))null else r.optString("refused"),if(r.has("wait_secs"))r.int("wait_secs") else null)
 }
 return GroupStatus(me,group,incoming,outgoing,o.optLong("version"),o.optBoolean("removed"))
}

/** `{rows:[...]}` from `Native.groupNearby`, sorted by name. */
fun parseNearby(json:String):List<NearbyRow> {
 val rows=JSONObject(json).optJSONArray("rows")?:return emptyList()
 return (0 until minOf(rows.length(),64)).mapNotNull{i->
  val r=rows.optJSONObject(i)?:return@mapNotNull null
  when(r.optString("type")){
   "device"->NearbyRow(r.getString("device_id"),r.optString("name"),group=false,kind=r.optString("kind"))
   "group"->NearbyRow(r.getString("group_id"),r.optString("group_name"),group=true,devices=r.int("devices"))
   else->null
  }
 }.sortedBy{it.name.lowercase()}
}

/** The members a game can run on (computers), as the library and play reach them. */
fun GroupStatus.hosts():List<PairedHost> = group?.members.orEmpty()
 .filter{!it.self&&it.kind=="computer"&&it.certificate.isNotEmpty()}
 .map{m->PairedHost(m.id,m.name,m.hints.addresses.firstOrNull().orEmpty(),m.certificate,
  wake=m.hints.wake.map{WakeInterface(it,null)}.takeIf{it.isNotEmpty()},reach=m.hints.addresses,names=m.hints.names)}
