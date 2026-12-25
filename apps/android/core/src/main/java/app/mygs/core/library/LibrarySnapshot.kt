package app.mygs.core.library

import org.json.JSONObject
import java.io.File
import app.mygs.core.hosts.PairedHost

/**
 * The library each host sent last, kept so the app opens on it before any host answers
 * One owner (the [LibraryModel]), a version field, written whole to
 * a temporary file and renamed; it sits in the app's private files. A missing, damaged or
 * unknown-version file reads as nothing kept. Version 2 keeps each body's ETag; a version 1 file
 * reads as bodies without one and is written as version 2 at the next answer.
 */
class LibrarySnapshot(private val file:File) {
 private var bodies:MutableMap<String,KeptLibrary>?=null

 /** Each host's last `GET /mygs/v1/library` body and its ETag, by host id. */
 @Synchronized fun read():Map<String,KeptLibrary> = (bodies?:load().also{bodies=it}).toMap()

 private fun load():MutableMap<String,KeptLibrary> = runCatching{
  val json=JSONObject(file.readText())
  val version=json.optInt("version")
  if(version!=1&&version!=VERSION)return@runCatching mutableMapOf()
  val hosts=json.getJSONObject("hosts")
  hosts.keys().asSequence().associateWithTo(mutableMapOf()){id->
   if(version==1)KeptLibrary(hosts.getString(id),null)
   else hosts.getJSONObject(id).let{KeptLibrary(it.getString("body"),it.optString("etag").ifEmpty{null})}
  }
 }.getOrDefault(mutableMapOf())

 @Synchronized fun put(hostId:String,body:String,etag:String?){
  val next=KeptLibrary(body,etag)
  read();if(bodies!![hostId]==next)return
  bodies!![hostId]=next;write()
 }
 /** Only [hostIds] stay: a host no longer paired, or one that removed this device, leaves. */
 @Synchronized fun keep(hostIds:Set<String>){
  read();if(bodies!!.keys.retainAll(hostIds))write()
 }
 private fun write(){runCatching{
  val hosts=JSONObject();bodies!!.forEach{(id,k)->hosts.put(id,JSONObject().put("body",k.body).put("etag",k.etag))}
  val json=JSONObject().put("version",VERSION).put("hosts",hosts)
  file.parentFile?.mkdirs()
  val tmp=File(file.path+".tmp");tmp.writeText(json.toString())
  if(!tmp.renameTo(file))tmp.delete()
 }}

 companion object { const val VERSION=2 }
}

/** A host's last library body and its ETag; null when the file was from before ETags. */
data class KeptLibrary(val body:String,val etag:String?)

/**
 * The hosts' views at start, before any host answered: each paired host with the games kept
 * from its last answer and their ETag. Nothing is shown running or busy until the host answers;
 * [confirm] gets the kept games and busy as sent, for a first answer of 304 that confirms them.
 */
fun keptViews(hosts:List<PairedHost>,kept:Map<String,KeptLibrary>,confirm:(String,Pair<List<Game>,Boolean>)->Unit={_,_->}):List<HostView> = hosts.map{h->
 val k=kept[h.id]
 val parsed=k?.let{runCatching{parseLibrary(h.id,it.body)}.getOrNull()}
 if(parsed!=null&&k.etag!=null)confirm(h.id,parsed)
 HostView(h,games=parsed?.first.orEmpty().map{if(it.isPlaying)it.copy(running=false,playedOnHost=false) else it},etag=k?.etag.takeIf{parsed!=null},libraryKnown=parsed!=null)
}
