package app.mygs.core.settings

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.library.Game
import app.mygs.core.library.Title
import app.mygs.core.stream.FOLLOW_GAME
import app.mygs.core.stream.parseResolution
import app.mygs.receiver.FeatureResponse
import org.json.JSONObject
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit

/**
 * A game's own values on this device, kept by the host the game copy is on:
 * `/mygs/v1/games/<id>/device-values`. [games] stays the cache the views read at once: a refresh reads the host's
 * values into it, and each change made through a view with a copy ([GameStreamSettings.forGame]) is sent to that
 * copy's host. A host that does not answer leaves the cache as it is; the failure is logged, never shown.
 * Values a build from before this change kept only on this device are sent once per copy before the host's are read ([refreshNow]).
 */
class HostGameValues(
 private val games:GameStreamSettings,
 /** One feature route on a host, blocking: [LibraryModel.feature]. */
 private val call:(hostId:String,method:String,path:String,body:JSONObject?)->FeatureResponse?,
 /** Runs a block off the UI thread. */
 private val run:(()->Unit)->Unit,
 /** The frame rate Display refresh asks for on this device: what a game's Display refresh is kept as on the host. */
 private val displayRate:()->Int,
 /** Runs a block on the UI thread. */
 private val post:(()->Unit)->Unit={it()},
){
 /** Raised after a refresh filled the cache: a view built before it is built again. */
 var version by mutableStateOf(0);private set

 init{games.changed={title,copy,keys->games.values(title).let{now->owe(copy,keys.associateWith{now[it]})};sendSoon(copy)}}

 /**
  * What was changed (pref key to value) or reset (null) here and [copy]'s host has not taken yet, kept over a restart. By
  * copy and with its value: the cache is the title's, and another copy's host may fill it meanwhile. A refresh sends it
  * first and never writes over it.
  */
 private fun owed(copy:Game):Map<String,Any?> =games.noted(owedName(copy)).takeIf{it.isNotEmpty()}?.let{runCatching{JSONObject(it)}.getOrNull()}
  ?.let{o->o.keys().asSequence().associateWith{k->o.get(k).takeUnless{it==JSONObject.NULL}}}.orEmpty()
 private fun note(copy:Game,owed:Map<String,Any?>)=games.note(owedName(copy),if(owed.isEmpty())"" else JSONObject().apply{owed.forEach{(k,v)->put(k,v?:JSONObject.NULL)}}.toString())
 private fun owedName(copy:Game)="host_values_owed#${copy.hostId}#${copy.id}"
 private fun owe(copy:Game,changed:Map<String,Any?>)=games.together{note(copy,owed(copy)+changed)}
 private val turns=java.util.concurrent.ConcurrentHashMap<String,Any>()
 /** One exchange of a copy's values at a time, so what is sent last is the newest and an answer is never older than what was sent. */
 private fun <T> turn(copy:Game,body:()->T):T=synchronized(turns.getOrPut(padKey(copy)){Any()},body)
 /** Each copy's changes made here, how many of them the last send knew, and the copies with a send on its way. */
 private val changes=java.util.concurrent.ConcurrentHashMap<String,Int>()
 private val tried=java.util.concurrent.ConcurrentHashMap<String,Int>()
 private val sending=java.util.concurrent.ConcurrentHashMap.newKeySet<String>()
 /**
  * Sends what [copy] is owed soon. One send per copy at a time takes the later changes along, so a host that does not
  * answer holds one worker, not all of them; after a failure they wait for the next change or refresh.
  */
 private fun sendSoon(copy:Game){
  val k=padKey(copy);changes.merge(k,1,Int::plus)
  run{
   // Read again once this send is over: a change meanwhile found it under way and left itself to it.
   while(tried[k]!=changes[k]&&sending.add(k)){
    val taken=try{tried[k]=changes.getValue(k);send(copy)}finally{sending.remove(k)}
    if(!taken)break
   }
  }
 }
 /**
  * Sends [copy]'s host everything it is owed; false when it did not answer or could not take it now. A host refuses a
  * whole write for one value it does not know, so a refused one goes again value by value: only that value stays owed,
  * and a reset it refuses has nothing to reset there.
  */
 private fun send(copy:Game):Boolean=turn(copy){
  val sent=owed(copy)
  if(sent.isEmpty())return@turn true
  val all=put(copy,sent)
  if(values(all)!=null){settle(copy,sent);return@turn true}
  if(all?.status!=REFUSED)return@turn false
  for((k,v) in sent){
   val r=if(sent.size==1)all else put(copy,mapOf(k to v))
   if(values(r)!=null||r?.status==REFUSED&&v==null)settle(copy,mapOf(k to v)) else if(r?.status!=REFUSED)return@turn false
  }
  true
 }
 /** [sent] is no longer owed, but for what was changed again since. */
 private fun settle(copy:Game,sent:Map<String,Any?>)=games.together{note(copy,owed(copy).filterNot{(k,v)->k in sent&&sent[k]==v})}

 private fun path(copy:Game)="/mygs/v1/games/${copy.id}/device-values"
 private fun mark(copy:Game)="host_values_migrated#${copy.hostId}#${copy.id}"
 private fun log(what:String,copy:Game)=runCatching{android.util.Log.w("MygsGameValues","$what host=${copy.hostId.take(8)} game=${copy.id.take(8)}")}
 private fun values(r:FeatureResponse?)=r?.takeIf{it.status==200}?.let{runCatching{JSONObject(String(it.body,Charsets.UTF_8)).getJSONObject("values")}.getOrNull()}

 /** Sends [prefs] (pref key to value; null is back to the general setting) to [copy]'s host in one write. */
 private fun put(copy:Game,prefs:Map<String,Any?>):FeatureResponse? {
  val body=JSONObject()
  prefs.forEach{(k,v)->REGISTRY[k]?.let{body.put(it,toRegistry(k,v,displayRate())?:JSONObject.NULL)}}
  val r=runCatching{call(copy.hostId,"PUT",path(copy),JSONObject().put("values",body))}.getOrNull()
  if(values(r)==null)log("write failed status=${r?.status}",copy)
  return r
 }

 /**
  * Reads [copy]'s values into [title]'s cache, blocking. While the copy is not migrated, [title]'s values kept on
  * this device are sent first, read back and compared, then the copy is marked migrated; until then a refresh
  * leaves the cache alone. The cache entries are never deleted by the migration: they are the cache. False on any failure.
  */
 fun refreshNow(title:Title,copy:Game):Boolean=turn(copy){
  // Not migrated: everything of the title's is owed to this copy's host, under what was changed for this copy itself. In one
  // step, so a change made meanwhile is never noted over with an older value.
  val (own,local)=if(games.marked(mark(copy)))emptyMap<String,Any?>() to emptyMap() else games.together{owed(copy).let{own->own to (games.values(title)+own).also{note(copy,it)}}}
  exchange(title,copy,local).also{ok->
   // The title's own values may change through another copy before the next try, which reads them again.
   if(!ok&&local.isNotEmpty())games.together{note(copy,owed(copy).filterNot{(k,v)->k !in own&&k in local&&local[k]==v})}
  }
 }
 /** Sends what is owed and reads the host's values into the cache; [local]: what a copy not migrated yet was owed by it. */
 private fun exchange(title:Title,copy:Game,local:Map<String,Any?>):Boolean {
  if(!send(copy))return false
  val host=values(runCatching{call(copy.hostId,"GET",path(copy),null)}.getOrNull())?:return false.also{log("read failed",copy)}
  if(local.isNotEmpty()){
   // What the host refused, or was changed since, is still owed and not there yet.
   val left=owed(copy).keys
   val sent=local.filterKeys{it !in left}.mapNotNull{(k,v)->REGISTRY[k]?.let{r->toRegistry(k,v,displayRate())?.let{r to it}}}
   if(sent.any{(k,v)->!same(v,host.opt(k))}){log("migration check failed",copy);return false}
  }
  games.mark(mark(copy))
  // What was changed here since is newer than this answer.
  games.replace(title,fromHost(host)){owed(copy)}
  post{version++}
  return true
 }

 /** [refreshNow], waited for at most [timeoutMs] (before a launch); past it the cache is used as it is. */
 fun refresh(title:Title,copy:Game,timeoutMs:Long=1500):Boolean {
  val task=FutureTask{refreshNow(title,copy)}
  Thread(task,"mygs-game-values").apply{isDaemon=true}.start()
  return runCatching{task.get(timeoutMs,TimeUnit.MILLISECONDS)}.getOrDefault(false)
 }
 /** [refreshNow] off the UI thread (a game page opened); [version] rises once it filled the cache. */
 fun refreshLater(title:Title,copy:Game)=run{readControllerType(copy);readLayouts(copy);refreshNow(title,copy)}

 /** Each copy's Virtual controller as its host keeps it for every device (`/mygs/v1/games/<id>/game-values`); absent until read. */
 private val pads=mutableStateMapOf<String,String>()
 private fun padKey(copy:Game)="${copy.hostId}#${copy.id}"
 private fun padPath(copy:Game)="/mygs/v1/games/${copy.id}/game-values"
 private fun padOf(r:FeatureResponse?)=values(r)?.optString(VIRTUAL_PAD)?.takeIf{it in PAD_VALUES}
 /** What Automatic picks for each copy when the game's list decides, as its host says. */
 private val automatic=mutableStateMapOf<String,String>()
 private fun automaticOf(r:FeatureResponse?)=r?.takeIf{it.status==200}?.let{runCatching{JSONObject(String(it.body,Charsets.UTF_8)).optString("automatic_pad")}.getOrNull()}?.takeIf{it in PAD_VALUES&&it!="auto"}
 /** The kind Automatic picks for [copy] when its list decides, else null (Automatic follows the pad held). */
 fun automaticType(copy:Game):String? =automatic[padKey(copy)]
 /** [copy]'s Virtual controller, or null until its host answered ([readControllerType]). */
 fun controllerType(copy:Game):String? =pads[padKey(copy)]
 /** [copy]'s Virtual controller is set for it on its host (anything but Automatic). */
 fun controllerTypeChanged(copy:Game)=controllerType(copy).let{it!=null&&it!="auto"}
 /** What each copy's host last said of its Virtual controller: what a refused pick goes back to. UI thread. */
 private val confirmedPads=HashMap<String,String>()
 /** Each copy's picks made and sent: a read behind one that still waits shows nothing. */
 private val padPicks=java.util.concurrent.ConcurrentHashMap<String,Int>()
 private val padsSent=java.util.concurrent.ConcurrentHashMap<String,Int>()
 private val padLocks=java.util.concurrent.ConcurrentHashMap<String,Any>()
 /** Reads [copy]'s Virtual controller from its host, blocking. A host that does not answer leaves it unknown; a pick made since stays. */
 fun readControllerType(copy:Game){
  val k=padKey(copy)
  synchronized(padLocks.getOrPut(k){Any()}){
   val seen=padPicks[k];val settled=seen==padsSent[k]
   val r=runCatching{call(copy.hostId,"GET",padPath(copy),null)}.getOrNull()
   val v=padOf(r);val a=automaticOf(r)
   if(v!=null)post{
    confirmedPads[k]=v
    if(settled&&padPicks[k]==seen)pads[k]=v
    if(a!=null)automatic[k]=a else automatic.remove(k)
   }
  }
 }
 /** Shows [value] at once and sends it to [copy]'s host, which switches a running game's controllers live; a refusal puts the host's value back. Stepping on sends only the last pick. Null resets it to Automatic. */
 fun changeControllerType(copy:Game,value:String?){
  val k=padKey(copy)
  val mine=padPicks.merge(k,1,Int::plus)!!
  pads[k]=value?:"auto"
  run{synchronized(padLocks.getOrPut(k){Any()}){
   if(padPicks[k]!=mine)return@run
   val r=runCatching{call(copy.hostId,"PUT",padPath(copy),JSONObject().put("values",JSONObject().put(VIRTUAL_PAD,value?:JSONObject.NULL)))}.getOrNull()
   padsSent[k]=mine
   val now=padOf(r)
   if(now==null)log("controller type failed status=${r?.status}",copy)
   post{
    if(now!=null)confirmedPads[k]=now
    if(padPicks[k]==mine)confirmedPads[k].let{if(it==null)pads.remove(k) else pads[k]=it}
   }
  }}
 }

 /** Each copy's controller layouts on its host: their names in order and the one every pad uses; absent until read. */
 private val layouts=mutableStateMapOf<String,GameLayouts>()
 /** What each copy's host last said, without a pick on its way: what a failed pick goes back to. Written on the UI thread. */
 private val confirmed=HashMap<String,GameLayouts>()
 /** The run ([Game.lastPlayed]) each copy's last pick could not reach: its deferred note ends with that run. UI thread. */
 private val deferredRun=HashMap<String,Long>()
 /** Each copy's picks started and finished: a read waits for, and a read or answer is dropped behind, a later pick. */
 private val layoutPicks=java.util.concurrent.ConcurrentHashMap<String,Int>()
 private val layoutDone=java.util.concurrent.ConcurrentHashMap<String,Int>()
 private fun picks(k:String)=layoutPicks[k]?:0
 private val layoutLocks=java.util.concurrent.ConcurrentHashMap<String,Any>()
 /** One request per copy at a time, its result posted before the lock is let go, so results land in request order. */
 private fun <T> layoutLock(k:String,body:()->T):T =synchronized(layoutLocks.getOrPut(k){Any()},body)
 private fun layoutsPath(copy:Game)="/mygs/v1/games/${copy.id}/controller-layouts"
 private fun layoutsOf(r:FeatureResponse?)=r?.takeIf{it.status==200}?.let{runCatching{GameLayouts.parse(JSONObject(String(it.body,Charsets.UTF_8)))}.getOrNull()}
 private fun readHost(copy:Game)=layoutsOf(runCatching{call(copy.hostId,"GET",layoutsPath(copy),null)}.getOrNull())
 /** [copy]'s layouts, or null until its host answered ([readLayouts]); a host without layouts never answers. */
 fun layouts(copy:Game):GameLayouts? =layouts[padKey(copy)]
 /** [copy] plays with a layout of its own on any pad. */
 fun layoutChanged(copy:Game)=layouts(copy)?.let{it.active!=null||it.others.isNotEmpty()}==true
 /** Reads [copy]'s layouts from its host, blocking; one waiting or started since then answers instead. */
 fun readLayouts(copy:Game){
  val k=padKey(copy)
  layoutLock(k){
   val seen=picks(k)
   if(seen!=(layoutDone[k]?:0))return@layoutLock
   val l=readHost(copy)
   // Every answer is what a failed pick goes back to; only one no pick overtook is shown. The last pick's note stays
   // while the host still reports that selection, and a deferred one only until the game is started again.
   if(l!=null)post{
    confirmed[k]=l
    if(picks(k)==seen)layouts[k]=layouts[k]?.takeIf{it.active==l.active&&it.others==l.others&&(it.note!=NEXT_LAUNCH||deferredRun[k]==copy.lastPlayed)}?.let{l.copy(note=it.note)}?:l
   }
  }
 }
 /**
  * Shows [id] (null: Default) as the layout of every pad at once and sends it to [copy]'s host, which sets the game's
  * default and clears each pad family's own choice in one write, then applies it live. Picks go to the host one at a
  * time and only the last is sent. A refusal or no answer reads the host again and says why on the row.
  */
 fun changeLayout(copy:Game,id:String?){
  val k=padKey(copy);val shown=layouts[k]?:return
  val mine=layoutPicks.merge(k,1,Int::plus)!!
  layouts[k]=shown.copy(active=id,others=emptySet(),note=null)
  run{
   layoutLock(k){
    if(picks(k)!=mine)return@layoutLock
    val r=runCatching{call(copy.hostId,"PUT","${layoutsPath(copy)}/active",JSONObject().put("choice","default").put("layout_id",id?:JSONObject.NULL).put("only",true))}.getOrNull()
    layoutDone.merge(k,mine,::maxOf)
    val now=layoutsOf(r)
    if(now!=null){
     val note=if(liveOf(r)=="failed")NEXT_LAUNCH else null
     post{confirmed[k]=now;if(picks(k)==mine){layouts[k]=now.copy(note=note);deferredRun[k]=copy.lastPlayed}}
     return@layoutLock
    }
    log("layout failed status=${r?.status}",copy)
    val note=refusal(r)
    // What the host keeps now: a pick it never answered may have landed, and a layout gone elsewhere is no longer listed.
    val read=readHost(copy)
    post{
     if(read!=null)confirmed[k]=read
     if(picks(k)==mine)layouts[k]=(confirmed[k]?:shown).copy(note=note)
    }
   }
  }
 }
 private fun liveOf(r:FeatureResponse?)=r?.let{runCatching{JSONObject(String(it.body,Charsets.UTF_8)).optString("live")}.getOrNull()}
 /** Why the host did not take a pick, from its typed code. */
 private fun refusal(r:FeatureResponse?):String {
  val code=r?.let{runCatching{JSONObject(String(it.body,Charsets.UTF_8)).optJSONObject("error")?.optString("code")}.getOrNull()}
  return when{r==null->"Host not reached";code=="device-not-allowed"->"Not allowed on this device";else->"Not changed"}
 }

 /** Use defaults for [title]'s [row] (null: every row), sent to [copy]'s host. */
 fun reset(title:Title,copy:Game?,row:String?=null){
  val keys=if(row==null)GameStreamSettings.KEYS else setOfNotNull(GameStreamSettings.ROW_KEYS[row])
  games.together{games.reset(title,row);copy?.let{owe(it,keys.associateWith{null})}}
  copy?.let(::sendSoon)
 }

 companion object {
  /** The host's per-game controller type: Automatic, Xbox, Xbox 360 or DualSense, the same on every device. */
  const val VIRTUAL_PAD="input.virtual_pad"
  private const val NEXT_LAUNCH="Applies next launch"
  /** The status of a write with a value the host does not take. */
  private const val REFUSED=400
  val PAD_VALUES=listOf("auto","xbox","xbox_360","dualsense","dualshock4")
  /** Each pref key of [GameStreamSettings.KEYS] and its registry key (core/src/settings_registry.rs `DEVICE_GAME_KEYS`). */
  val REGISTRY=mapOf(
   "resolution" to "display.resolution","fps" to "display.fps","hdr" to "display.hdr","picture_fit" to "display.aspect",
   "frame_pacing" to "streaming.frame_pacing","match_refresh_mode" to "streaming.match_refresh",
   "bitrate_mbps" to "streaming.bitrate","max_bitrate_mbps" to "streaming.max_bitrate","codec" to "streaming.video_codec",
   "latency" to "streaming.latency","chroma" to "streaming.chroma","fec" to "streaming.fec",
   "stream_audio" to "streaming.audio","audio_channels" to "streaming.audio_channels","microphone" to "streaming.microphone",
   "audio_codec" to "streaming.audio_codec","system_audio_effects" to "streaming.system_audio_effects","audio_frame" to "streaming.audio_frame",
   "deadzone" to "input.deadzone","swap_face_buttons" to "input.swap_face_buttons",
   "capture_mouse" to "input.capture_mouse","touch_mode" to "input.touch_mode","touch_sensitivity" to "input.touch_sensitivity",
   "stats" to "streaming.stats_bar","stats_position" to "streaming.stats_position","stats_overlay" to "streaming.stats_overlay",
  )
  private val BOOLEANS=setOf("hdr","stream_audio","microphone","system_audio_effects","swap_face_buttons","capture_mouse","stats","stats_overlay")
  private val INTS=setOf("fps","bitrate_mbps","max_bitrate_mbps","deadzone","touch_sensitivity")

  /** The even width of a 16:9 picture [height] high: 480 is 854 × 480. */
  fun width(height:Int)=(height*8+4)/9*2

  /**
   * A pref value as the registry keeps it; null is the general setting. A height is its 16:9 size, 0 "current".
   * Frame rate 0 is unset.
   */
  // shortcut: Display refresh has no registry form, so it is kept as the rate it resolves to on this device ([displayRate]); a registry choice for it would keep it.
  fun toRegistry(pref:String,value:Any?,displayRate:Int):Any? =when(pref){
   "resolution"->when(value){0->"current";is Int->"${width(value)}x$value";is String->value;else->null}
   "fps"->when(value){null,0->null;ClientSettings.DISPLAY_REFRESH->displayRate;else->value}
   "fec"->when(value){true->"on";false->"off";else->value}
   else->value
  }
  /** A registry value as [pref] keeps it, or null where it is not one: a 16:9 size is its height, "current" 0. */
  fun fromRegistry(pref:String,value:Any?):Any? =when{
   value==null||value==JSONObject.NULL->null
   pref=="resolution"->(value as? String)?.let{s->if(s=="current")0 else if(s==FOLLOW_GAME)s else parseResolution(s)?.let{(w,h)->if(w==width(h))h else s}}
   pref in BOOLEANS->value as? Boolean
   pref in INTS->(value as? Number)?.toInt()
   else->value as? String
  }
  /** The host's `values` as pref values. */
  fun fromHost(values:JSONObject):Map<String,Any> =REGISTRY.mapNotNull{(p,r)->fromRegistry(p,values.opt(r))?.let{p to it}}.toMap()
  private fun same(a:Any?,b:Any?)=if(a is Number&&b is Number)a.toLong()==b.toLong() else a==b
 }
}

/**
 * A game's saved layouts in its host's order, the game's default ([active], null: Default), the other choices that
 * have their own layout ([others]: pad families), and the line under the row ([note]: why a pick did not apply).
 */
data class GameLayouts(val names:List<Pair<String,String>>,val active:String?,val others:Set<String> =emptySet(),val note:String?=null){
 companion object {
  fun parse(o:JSONObject):GameLayouts {
   val list=o.getJSONArray("layouts");val active=o.optJSONObject("active")
   val others=active?.keys()?.asSequence()?.filter{it!="default"&&active.optString(it).isNotEmpty()}?.toSet().orEmpty()
   return GameLayouts((0 until list.length()).map{list.getJSONObject(it).let{l->l.getString("id") to l.getString("name")}},active?.optString("default")?.takeIf{it.isNotEmpty()},others)
  }
 }
}
