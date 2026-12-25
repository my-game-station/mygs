package app.mygs.receiver.tv

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Shader
import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.LibraryModel
import app.mygs.receiver.FeatureResponse
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.ConcurrentHashMap

internal val PREVIEW_DEN="a".repeat(64)
internal val PREVIEW_DECK="b".repeat(64)
internal val PREVIEW_BIRCH="d".repeat(64)
internal fun previewId(n:Int)="%064x".format(n)

private fun o(vararg fields:Pair<String,Any?>)=JSONObject().apply{for((k,v) in fields)if(v!=null)put(k,v)}
private fun l(vararg items:Any)=JSONArray(items.toList())
private const val GB=1L shl 30

/**
 * The made-up hosts of [TvPreview]: they answer the feature routes as real ones do, so everything over the library model
 * is the app's own code. Names are made up, pictures are drawn here, and what the owner changes is kept until the app ends.
 */
internal class PreviewHosts(private val scene:String){
 /** Hosts that do not answer (any more). */
 val dark:MutableSet<String> =ConcurrentHashMap.newKeySet<String>().apply{if(scene=="dark"){add(PREVIEW_DEN);add(PREVIEW_DECK)};add(PREVIEW_BIRCH)}
 private val start=System.currentTimeMillis()
 /** A copy's changed library fields, a page's changed values and a game's own values, each by host and id. */
 private val marks=HashMap<String,JSONObject>()
 private val pages=HashMap<String,Any>()
 private val own=HashMap<String,JSONObject>()
 private val dismissed=HashSet<String>()
 private var order=0L
 private val jobs=mapOf(PREVIEW_DEN to denJobs(),PREVIEW_DECK to deckJobs())

 fun call(host:PairedHost,request:String):FeatureResponse?{
  // Still looking: no answer comes.
  if(scene=="loading")Thread.sleep(3_600_000)
  if(host.id in dark)return null
  val q=JSONObject(request);val id=q.getLong("request_id");val path=q.getString("path");val tag=q.opt("if_none_match") as? String
  fun frame(status:Int,body:ByteArray,type:String="application/json",etag:String?=null)=FeatureResponse.decode(
   (o("request_id" to id,"status" to status,"content_type" to type,"length" to body.size,"etag" to (etag?:JSONObject.NULL)).toString()+"\n").toByteArray()+body,id)
  if(path.startsWith("/mygs/v1/art/")||"/icon/" in path){
   if(tag!=null)return frame(304,ByteArray(0),"image/png",tag)
   return picture(path)?.let{frame(200,it,"image/png","1")}?:frame(404,"{}".toByteArray())
  }
  // The host answers a table that did not change after 15 s.
  if(path==LibraryModel.NOW_PLAYING&&tag!=null){Thread.sleep(15_000);return frame(304,ByteArray(0),etag=tag)}
  val (status,text)=synchronized(this){answer(host.id,q.getString("method"),path,q.optJSONObject("body")).let{it.first to it.second.toString()}}
  val etag=Integer.toHexString(text.hashCode())
  return if(status==200&&tag==etag)frame(304,ByteArray(0),etag=etag) else frame(status,text.toByteArray(),etag=etag)
 }

 private fun answer(host:String,method:String,path:String,body:JSONObject?):Pair<Int,JSONObject>{
  val p=path.removePrefix("/mygs/v1/").split('/')
  if(method!="GET"&&scene=="refuse"&&p[0]!="asks")return 409 to o("message" to "The save file is in use.","error" to when{
   p.last()=="install"->return 403 to o("error" to "remote-install-off")
   p.last()=="uninstall"->"client-required"
   "actions" in p||"jobs" in p->"action-failed"
   else->"value-invalid"
  })
  val key=p.getOrNull(1).orEmpty().let{"$host:$it"}
  return when(p[0]){
   "library"->200 to library(host)
   "now-playing"->200 to o("playing" to if(scene=="empty")l() else l(
    o("hostId" to PREVIEW_DECK,"gameId" to previewId(3),"device" to "Pocket phone","deviceId" to "p","yours" to false,"state" to "playing"),
    o("hostId" to PREVIEW_DEN,"gameId" to previewId(1),"device" to "Cedar","deviceId" to "h","yours" to false,"state" to "playing")))
   "jobs"->if(p.size==1)200 to o("jobs" to JSONArray(jobs[host].orEmpty())) else changeJob(host,p,body?:JSONObject())
   "controller-session"->200 to roster(host)
   "controllers"->if(p.size==1)200 to o("pads" to pads(host)) else if(method=="GET")reading(p[1]) else 200 to o()
   "notifications"->{if(p.size>2)dismissed+=key;200 to o("items" to JSONArray(notices(host).filter{"$host:${it.getString("id")}" !in dismissed}))}
   "extensions"->when(p.size){
    1->200 to o("extensions" to extensions(host))
    else->pageAnswer(host,p,method,body){extensionPage(host,p[1])}
   }
   "games"->when(p[2]){
    "marks"->{val m=marks.getOrPut(key){JSONObject()};body?.let{b->b.keys().forEach{f->m.put(f,b.get(f))}};200 to o()}
    "seen"->{marks.getOrPut(key){JSONObject()}.put("new",false);204 to o()}
    "device-values","game-values"->{
     val kept=own.getOrPut("$key/${p[2]}"){if(p[2]=="game-values")o("input.virtual_pad" to "auto") else if(p[1]==previewId(4))o("display.fps" to 30,"streaming.bitrate" to 20) else o()}
     body?.optJSONObject("values")?.let{v->v.keys().forEach{f->if(v.isNull(f))kept.remove(f) else kept.put(f,v.get(f))}}
     200 to o("values" to kept,"automatic_pad" to "xbox_360")
    }
    "controller-layouts"->{
     val kept=own.getOrPut("$key/layout"){o("default" to "l2")}
     if(method=="PUT"&&body!=null)kept.put("default",body.opt("layout_id"))
     200 to o("layouts" to l(o("id" to "l1","name" to "Racing"),o("id" to "l2","name" to "One hand, with everything on the right side")),
      "active" to if(kept.isNull("default"))o() else kept)
    }
    else->pageAnswer(host,p,method,body){gamePage(host,p[1])}
   }
   "client-updates"->if(scene=="update"&&p[2]=="info")200 to o("package" to p[1],"signerSha256" to p[3],"versionCode" to p[4].toLong()+1,"versionName" to "99.0.0","sha256" to "0".repeat(64),"size" to 50_000_000)
    else 404 to o()
   // Settings pages too: the TV draws the ones it carries, as with an older host.
   else->404 to o("error" to "not-found")
  }
 }

 // The library.
 private fun library(host:String):JSONObject{
  val games=JSONArray()
  if(scene!="empty"){
   NAMES.forEachIndexed{i,name->if(home(i)==host||i==0)games.put(game(host,i+1,name,i))}
   if(host==PREVIEW_DECK){
    games.put(game(host,101,"Star Forge Golden Edition",-1).apply{put("title_key","star forge");put("edition","Golden Edition");put("source","epic");put("store","epic")})
    games.put(game(host,102,"Star Forge Demo",-1).apply{put("title_key","");put("variant_kind","demo");put("parent_id","4");put("installed",false);put("launch_ready",false)})
   }
  }
  return o("games" to games,"pc_busy" to false)
 }
 private fun home(i:Int)=if(i%3==2)PREVIEW_DECK else PREVIEW_DEN
 private fun game(host:String,n:Int,name:String,i:Int):JSONObject{
  val g=o("id" to previewId(n),"name" to name,"title_key" to name.lowercase(),"installed" to true,"launch_ready" to true,"source" to "steam","store" to "steam","source_id" to "${if(i<0)n else i}",
   "favorite" to false,"hidden" to false,"size" to (n%40+1)*GB,"version" to "1.$n.0","install_capabilities" to l("install","uninstall","verify"),"asks" to (scene=="play"),
   "info" to o("year" to "${2000+n%26}","genres" to l("Adventure","Puzzle"),"summary" to "A small game about ${name.lowercase()}, made up for this preview."))
  fun set(vararg f:Pair<String,Any?>){for((k,v) in f)g.put(k,v)}
  fun missing()=set("installed" to false,"launch_ready" to false)
  fun extension()=set("source" to "demostation","store" to "","extension" to "demostation","extension_badge" to ICON)
  when(i){
   0->set("favorite" to true,"logo" to true,"local_running" to (host==PREVIEW_DEN),"play_secs" to 45_300,"play_status" to "playing","last_played" to start/1000-3600)
   1->set("store_update" to true)
   2->set("running" to true)
   3->set("logo" to true,"play_secs" to 7_260,"play_status" to "beaten","last_played" to start/1000-86_400,"for_you" to 0.9)
   4->set("last_played" to start/1000-7200,"for_you" to 0.7)
   5->set("source" to "epic","store" to "epic","new" to true)
   6->set("source" to "gog","store" to "gog")
   7->missing()
   8->set("launch_ready" to false,"readiness_reason" to "Choose a compatibility tool on the host first")
   9->set("source" to "amazon","store" to "amazon")
   11->{missing();extension();set("install_state" to "needs_input","needs" to "a disc image")}
   12->{missing();extension();set("install_state" to "not_built")}
   13->{extension();set("update_available" to "2.0")}
   14->set("hidden" to true)
   // Nothing known beyond its name, and no page.
   15->set("info" to JSONObject.NULL,"size" to 0,"version" to "","install_capabilities" to l())
   16->set("source" to "local","store" to "","source_id" to "")
   18->set("logo" to true,"for_you" to 0.8,"edition" to "Definitive Anniversary Edition","version" to "2026.12.1-rc4","play_secs" to 4_000_000,"play_status" to "completed","info" to o("year" to "2026",
    "genres" to l("Role-playing","Strategy","Simulation","Visual novel"),"summary" to List(12){"The keeper walks from one lighthouse to the next, and at each of them the sea has another story to tell."}.joinToString(" ")))
  }
  // Nothing plays: what else moves on the screen shows.
  if(scene.startsWith("quiet"))set("running" to false,"local_running" to false)
  // Every logo we have, of games that are installed and of ones that are not.
  if(scene=="logos"&&i in 3..14){LOGOS[(i-3)%6].let{set("source" to it,"store" to it,"extension" to "","extension_badge" to "","install_state" to "")};set("installed" to (i<9),"launch_ready" to (i<9))}
  marks["$host:${previewId(n)}"]?.let{m->m.keys().forEach{g.put(it,m.get(it))}}
  return g
 }
 private fun roster(host:String)=if(scene=="empty"||scene.startsWith("quiet"))o("state" to "idle") else if(host==PREVIEW_DECK)o("state" to "running","instance" to "i1","game" to "Neon Drift","host" to "Maple","screen" to "Pocket phone","roster" to 1,"players" to l(
   o("player" to 1,"family" to "dualsense","device" to "Pocket phone"),o("player" to 2,"family" to "xbox_series","device" to "A television with a rather long name"),o("player" to 3,"family" to "switch_pro","device" to "Maple","host" to true)))
  else o("state" to "running","instance" to "i2","game" to "Hollow Depths","host" to "Cedar","local" to true,"roster" to 1,"players" to l(o("player" to 1,"family" to "generic","device" to "Cedar","host" to true)))

 // Downloads.
 private fun job(id:String,kind:String,game:String,title:String,state:String,done:Long?=null,total:Long?=null,store:String="steam",category:String="downloads",more:JSONObject.()->Unit={}):JSONObject{
  order++
  return o("id" to id,"kind" to kind,"store" to store,"game_id" to "$store:$game","title" to title,"category" to category,"order" to order,"updated" to start/1000-order*order*400,"status" to "",
   "phase" to o("state" to state),"progress" to done?.let{o("done" to it,"total" to total)}).apply(more)
 }
 private fun denJobs():ArrayList<JSONObject> =if(scene=="quiet")arrayListOf()
  // Jobs whose amount nobody knows: an installed game's, and the setup of one that waits for it.
  else if(scene=="unknown"||scene=="quietbar")arrayListOf(job("known","verify","3","Castle Quest","running",3*GB,11*GB),job("unknown-1","verify","10","Moon Base","running"),
   job("unknown-2","extension","12","Robot Arena","running",store=""){put("extension",o("item" to "setup","label" to "Set up","game" to previewId(13)))})
  else if(scene.startsWith("left"))arrayListOf(
  // What a paired device may do with a failed job of a game that is not installed.
  job("left",when(scene){"leftimport"->"import";"leftuninstall"->"uninstall";else->"download"},"7","Echo Woods","failed"){
   put("status","The drive was removed while files were moved");put("may",o("resume" to (scene=="leftretry"),"pause" to false))
  }) else if(scene!="downloads")ArrayList() else arrayListOf(
  job("run-1","download","7","Pixel Farm","running",(8.4*GB).toLong(),20*GB){getJSONObject("progress").put("bytes_per_second",48_000_000).put("eta_seconds",260)},
  job("run-2","verify","10","Moon Base","running",3*GB,11*GB){put("stage",o("index" to 1,"count" to 2,"word" to "Checking files","unit" to "bytes"))},
  job("pause-1","download","9","Desert Run","paused_by_user",71*GB/10,10*GB,"amazon"),
  job("pause-2","update","3","Castle Quest","paused_while_playing",2*GB,5*GB){put("status","Paused while a game plays")},
  job("retry-1","download","6","Iron Valley","waiting_retry",GB,9*GB,"gog"){put("status","Connection lost, trying again")},
  job("owner-1","download","4","Star Forge","needs_owner"){put("status","Sign in on Cedar to continue")},
  job("queue-1","update","1","Sky Rally","queued",0,3*GB),
  job("queue-2","tool_install","p","Proton 9.0-4","queued",store=""),
  job("queue-3","download","18",LONG,"queued"),
  job("done-1","tool_install","r","steamrt4 4.0.20261110","completed",175_000_000,175_000_000,""),
  job("done-2","extension-install","d","DemoStation 1.2.0","completed",store=""),
  job("fail-1","download","8","Frost Peak","failed",6*GB,30*GB){put("status","There is not enough space for this game on the drive it was going to")},
  job("fail-2","tool_install","u","umu 1.4.4","failed",store=""){put("last_error_code","update-required")},
  job("fail-3","uninstall","12","Robot Arena","failed"){put("last_error_code","client-required")},
  job("stop-1","download","15","Lava Lake","cancelled",GB,4*GB),
  job("done-3","backup","0","Hollow Depths","completed",category="background"))
 private fun deckJobs():ArrayList<JSONObject> =if(scene!="downloads")ArrayList() else arrayListOf(
  job("run-1","download","5","Ocean Tales","running",store="epic"){put("step","Preparing")},
  job("run-2","download","14","Dragon Gate","running",9*GB,12*GB){getJSONObject("progress").put("bytes_per_second",9_500_000).put("eta_seconds",5_400)},
  job("done-1","download","17","Echo Woods","completed",14*GB,14*GB))
 private fun changeJob(host:String,p:List<String>,body:JSONObject):Pair<Int,JSONObject>{
  val list=jobs[host]?:return 404 to o()
  val id=body.optString("id");val store=body.optString("store")
  when(p.last()){
   "install"->{
    if(scene=="needs"&&!body.has("launcher"))return 409 to o("error" to "launcher-required","launcher" to NEEDS)
    list+=job("run-${order+1}","download",id,NAMES.getOrNull(id.toIntOrNull()?:-1)?:"Star Forge Demo","running",2*GB,9*GB,store){getJSONObject("progress").put("bytes_per_second",48_000_000).put("eta_seconds",150)}
   }
   "uninstall"->list+=job("gone-${order+1}","uninstall",id,NAMES.getOrNull(id.toIntOrNull()?:-1)?:"Game","running",store=store)
   else->list.firstOrNull{it.getString("id")==if(p.size==3)p[1] else id}?.getJSONObject("phase")?.put("state",when(p.last()){"pause"->"paused_by_user";"resume"->"running";else->"cancelled"})
  }
  return 200 to o()
 }

 // Controllers.
 private fun pads(host:String)=if(scene!="pads")l() else if(host==PREVIEW_DEN)l(
   o("id" to "live","name" to "DualSense Wireless Controller","connection" to "bluetooth","battery" to 64,"playing" to "Hollow Depths","family" to "dualsense"),
   o("id" to "busy","name" to "Xbox Wireless Controller","connection" to "usb","charging" to true,"family" to "xbox_series"),
   o("id" to "gone","name" to "A racing wheel with a very long product name from its maker","connection" to "usb","family" to "generic"))
  else l(o("id" to "wait","name" to "Pro Controller","connection" to "bluetooth","battery" to 8,"family" to "switch_pro"),
   o("id" to "live","name" to "Steam Controller","connection" to "usb","family" to "steam"))
 private fun reading(pad:String):Pair<Int,JSONObject> =when(pad){
  "busy"->409 to o()
  "gone"->404 to o()
  "wait"->200 to o("state" to "waiting")
  else->200 to o("state" to "live","buttons" to JSONArray(List(23){when(it){0,4,12,17->1.0;6->0.62;7->1.0;else->0.0}}),"axes" to l(0.71,-0.7,0.0,0.05),
   "trail" to JSONArray(List(64){val a=it*Math.PI/32;l(Math.cos(a),Math.sin(a),0.0,0.05)}),"touches" to l(o("x" to 0.3,"y" to 0.6),JSONObject.NULL),"gyro" to l(12.0,-4.0,1.0))
 }

 // Notifications.
 private fun notice(id:String,title:String,body:String,minutes:Int,severity:String="info",action:String?=null,needs:Boolean=false,count:Int=1)=
  o("id" to id,"title" to title,"body" to body,"created" to start-minutes*60_000L,"updated" to start-minutes*60_000L,"severity" to severity,"action" to action,"kind" to if(needs)"needs_owner" else "event","count" to count)
 private fun notices(host:String):List<JSONObject> =when{
  scene=="banner"&&host==PREVIEW_DEN&&System.currentTimeMillis()-start>8_000->listOf(
   notice("b1","Sky Rally finished downloading","",0,action="open_job"),notice("b2","Sign in to a store again","Downloads of three games wait until you do.",0,"warning","open_job",needs=true))
  scene!="notices"->emptyList()
  host==PREVIEW_DEN->listOf(
   notice("n1","The save of Castle Quest could not be uploaded","There is no connection to the store. The save on Cedar is safe and is uploaded the next time the game closes with a connection.",0,"error"),
   notice("n2","Willow wants to join the group","Answer on any device of the group.",3,action="pair_request",needs=true),
   notice("n3","Sky Rally finished downloading","20.0 GB",12,action="open_job"),
   notice("n4","Moon Base was updated","",55,action="open_game",count=3),
   notice("n5","The drive with your games is almost full","4 GB left",200,"warning"))
  else->listOf(notice("m1","Not using the controller?","Neon Drift may need another controller type.",1,action="try_controller"),
   notice("m2","A notification with a title that is much longer than the card it is shown on","",60*30))
 }

 // Extensions and the pages games and extensions describe.
 private fun extensions(host:String)=if(host==PREVIEW_DEN)l(o("id" to "demostation","name" to "DemoStation","version" to "1.2.0","status" to "ready"),
   o("id" to "pocketplay","name" to "PocketPlay","version" to "0.9.1","disabled" to true),o("id" to "oldcube","name" to "OldCube with a long name for an extension","version" to "","status" to "failed"))
  else l(o("id" to "demostation","name" to "DemoStation","version" to "1.1.0","status" to "ready"))
 private fun pageAnswer(host:String,p:List<String>,method:String,body:JSONObject?,page:()->JSONObject?):Pair<Int,JSONObject>{
  val now=page()?:return 404 to o("error" to "not-found")
  if(method=="GET")return 200 to now
  if(p[2]=="values"){body?.optJSONObject("values")?.let{v->v.keys().forEach{f->val row="$host:${p[1]}/$f";if(v.isNull(f))pages.remove(row) else pages[row]=v.get(f)}};return 200 to page()!!}
  return 200 to o("page" to now,"message" to "Done: ${p.last()}")
 }
 private fun paged(vararg fields:Pair<String,Any?>)=o(*fields).let{it.put("revision",Integer.toHexString(it.toString().hashCode()))}
 private fun gamePage(host:String,id:String):JSONObject?=when(id){
  previewId(16)->null
  previewId(4)->paged("game" to id,"source" to o("kind" to "extension","id" to "demostation","name" to "DemoStation","roles" to l("emulator")),"standard" to STANDARD,"sections" to sections("$host:$id","game_on_device"))
  else->paged("game" to id,"standard" to STANDARD,"sections" to l())
 }
 private fun extensionPage(host:String,id:String)=if(id!="demostation")null else
  paged("source" to o("kind" to "extension","id" to id,"name" to "DemoStation","roles" to l("emulator")),"launcher_game" to previewId(900),"sections" to sections("$host:$id","device"))
 private fun sections(key:String,scope:String):JSONArray{
  fun item(id:String,kind:String,label:String,value:Any,vararg more:Pair<String,Any?>):JSONObject{
   val set=pages["$key/$id"]
   return o("id" to id,"kind" to kind,"label" to label,"scope" to scope,"value" to (set?:value),"default" to value,"from" to if(set!=null)scope else "default").apply{for((k,v) in more)put(k,v)}
  }
  fun button(id:String,label:String,vararg more:Pair<String,Any?>)=o("id" to id,"kind" to "button","label" to label,"remote" to true).apply{for((k,v) in more)put(k,v)}
  fun section(id:String,surface:String,tab:String?,title:String?,vararg items:JSONObject)=o("id" to id,"surface" to surface,"tab" to tab,"title" to title,"revision" to "1","items" to l(*items))
  fun options(vararg v:Pair<String,String>)=JSONArray(v.map{o("value" to it.first,"label" to it.second)})
  return l(
   section("look","panel","display","Graphics",
    item("sharp","switch","Sharper picture",true,"restart" to "live","help" to "Costs a little speed"),
    item("aspect","choice","Shape","wide","options" to options("wide" to "16:9","tall" to "4:3","stretch" to "Stretched to the whole screen, whatever its shape")),
    item("scale","slider","Texture scale",125,"min" to 50,"max" to 200,"step" to 25,"unit" to "%","stops" to l(o("value" to 100,"label" to "Native")),"restart" to "restart"),
    item("bright","slider","Brightness",40,"min" to 0,"max" to 100,"step" to 5),
    item("tint","colour","Tint","#3366ff","palette" to options("#3366ff" to "Blue","#22aa66" to "Green","#cc4433" to "Red")),
    item("locked","switch","Ray tracing",false,"disabled_reason" to "This device's graphics card cannot do it"),
    item("shared","choice","Region","eu","scope" to "game","options" to options("eu" to "Europe","us" to "America")),
    item("child","switch","Extra sharp",false,"visible_if" to o("key" to "sharp","equals" to true))),
   section("mods","panel","mods","Mods",
    item("order","toggle_list","Load order",l("m1","m3"),"orderable" to true,"entries" to l(o("id" to "m1","label" to "Better water"),o("id" to "m2","label" to "A mod with a name that does not fit on one line of the panel"),o("id" to "m3","label" to "Quiet birds"))),
    item("cheats","toggle_list","Cheats",l("health"),"entries" to l(o("id" to "health","label" to "Infinite health"),o("id" to "coins","label" to "Max coins"))),
    button("fetch","Fetch cheats","confirm" to "Download the cheat file for this game?","help" to "From the extension's own list")),
   section("care","panel","maintenance","Care",
    button("clear","Clear shaders","confirm" to "Clear the shaders of this game? The next start takes longer.","danger" to true),
    button("folder","Open folder","remote" to false,"disabled_reason" to "Only on the host"),
    o("id" to "update","kind" to "progress","label" to "Update","job_id" to "run-1"),
    o("id" to "note","kind" to "info","label" to "Last check","text" to "Every file was in order.\nChecked with the list of version 1.4.0.","copy" to true)),
   section("deep","panel","advanced","Start",
    item("args","text","Launch arguments","","nullable" to true,"max_len" to 64),
    item("bind","text","Menu key","Escape","format" to "binding"),
    item("cap","number","Frame cap",60,"min" to 30,"max" to 240,"unit" to "fps","stops" to l(o("value" to 60,"label" to "60"),o("value" to 120,"label" to "120"))),
    item("band","range","Trigger range",l(20,80),"min" to 0,"max" to 100,"unit" to "%"),
    item("langs","multi","Languages",l("en"),"min_items" to 1,"max_items" to 2,"options" to options("en" to "English","ar" to "العربية","fr" to "Français"))),
   section("content","panel","about","Additional content",
    o("id" to "rows","kind" to "rows","label" to "Additional content","rows" to l(o("id" to "a","label" to "Bonus suit","value" to "Add-on"),o("id" to "b","label" to "Update 1.02 with a longer name than usual","value" to "Update")))),
   section("source","panel","source","Emulation",
    item("precision","choice","Shader precision","fast","options" to options("fast" to "Fast","exact" to "Exact")),
    *(if(scope=="device")arrayOf(button("open","Open DemoStation","launch" to true)) else emptyArray<JSONObject>())),
   section("hero","hero",null,null,button("photo","Photo mode","icon" to ICON)),
   section("trophies","banner",null,"Trophies",o("id" to "cards","kind" to "cards","label" to "Trophies","cards" to l(
    o("id" to "1","label" to "First steps","description" to "Leave the village.","image" to ICON,"unlocked" to true,"tier" to "bronze","unlocked_at" to "2026-10-14T16:55:10Z"),
    o("id" to "2","label" to "The one with a title that is too long","description" to "Do everything there is to do, twice, and then once more.","image" to ICON,"unlocked" to false,"tier" to "gold","percent" to 37),
    o("id" to "3","label" to "Secret","unlocked" to false,"hidden" to true),o("id" to "4","label" to "Collector","unlocked" to false,"tier" to "silver"),o("id" to "5","label" to "Swimmer","unlocked" to true,"tier" to "bronze")))),
   section("copies","banner",null,"Installations",o("id" to "copies","kind" to "rows","label" to "Installed copies","rows" to l(o("id" to "a","label" to "Version 1.4.0","value" to "In use"),o("id" to "b","label" to "Version 1.3.2","value" to "Kept")))),
   section("menu","menu",null,null,button("launch.cheats","Launch with cheats","icon" to ICON,"launch" to true)),
   section("live","overlay",null,"DemoStation",
    item("speed","number","Speed",1,"min" to 1,"max" to 4,"restart" to "live"),item("rewind","switch","Rewind",false,"restart" to "live"),item("core","switch","Second core",true)))
 }

 // Pictures.
 private fun picture(path:String):ByteArray?{
  val out=java.io.ByteArrayOutputStream()
  if("/icon/" in path)drawing(7,96,96,"").compress(Bitmap.CompressFormat.PNG,100,out)
  else{
   val (id,kind)=path.removePrefix("/mygs/v1/art/").split('/')
   val n=id.toInt(16)
   // One game has none, as many real ones do.
   if(n==18)return null
   val name=if(n>100)"Star Forge" else NAMES.getOrNull(n-1)?:return null
   when(kind){
    "cover"->drawing(n,600,900,name).compress(Bitmap.CompressFormat.PNG,100,out)
    "thumb"->drawing(n,300,450,name).compress(Bitmap.CompressFormat.PNG,100,out)
    "background","backdrop"->drawing(n,1280,720,"").compress(Bitmap.CompressFormat.JPEG,90,out)
    "logo","mark"->drawing(n,640,360,name,logo=true).compress(Bitmap.CompressFormat.PNG,100,out)
    else->return null
   }
  }
  return out.toByteArray()
 }

 companion object{
  const val LONG="The Extraordinarily Long Chronicle of the Wandering Lighthouse Keeper: Definitive Anniversary Edition"
  private const val ICON="1a2b3c4d5e6f7081"
  private val LOGOS=listOf("steam","epic","gog","amazon","kytyps5","astroport")
  val NAMES=listOf("Hollow Depths","Sky Rally","Neon Drift","Castle Quest","Star Forge","Ocean Tales","Iron Valley","Pixel Farm",
   "Frost Peak","Desert Run","Moon Base","Jungle Path","Robot Arena","Cloud City","Dragon Gate","Lava Lake","Tiny Kart","Echo Woods",LONG,"رحلة القمر")
  /** The launcher extension a host asks for: only its form is checked here, nothing opens it. */
  val NEEDS=o("id" to "demostation","name" to "DemoStation","url" to "https://github.com/example/demostation","own_copy" to true)
  private fun live(vararg more:Pair<String,Any?>)=o("level" to "full","live" to "live","applier" to "source",*more)
  private val STANDARD=o("display.resolution" to live("values" to l("current","1280x720","1920x1080","2560x1440")),"display.fps" to live("values" to l(30,60,120)),
   "display.hdr" to o("level" to "full","live" to "next_launch"),"perf.upscaling" to live("default" to true),
   "perf.upscaler" to live("choices" to l(o("value" to "fsr","label" to "FSR"),o("value" to "xess","label" to "XeSS")),"default" to "fsr"),
   "perf.render_scale" to live("choices" to l(o("value" to 50,"label" to "Performance"),o("value" to 67,"label" to "Quality"),o("value" to 100,"label" to "Native")),"default" to 67))
  /** A drawn cover, background or logo for game [n]: two shades of its own colour and its name. */
  fun drawing(n:Int,w:Int,h:Int,name:String,logo:Boolean=false):Bitmap{
   val b=Bitmap.createBitmap(w,h,Bitmap.Config.ARGB_8888);val c=Canvas(b);val hue=(n*47f)%360f
   if(!logo)c.drawRect(0f,0f,w.toFloat(),h.toFloat(),Paint().apply{shader=LinearGradient(0f,0f,w*0.6f,h.toFloat(),
    Color.HSVToColor(floatArrayOf(hue,0.65f,0.75f)),Color.HSVToColor(floatArrayOf((hue+50)%360,0.8f,0.25f)),Shader.TileMode.CLAMP)})
   if(name.isEmpty())return b
   val p=Paint(Paint.ANTI_ALIAS_FLAG).apply{color=Color.WHITE;textSize=w/7f;isFakeBoldText=true}
   val words=name.split(' ').take(if(logo)3 else 5)
   words.forEachIndexed{i,word->c.drawText(word,w*0.08f,h*(if(logo)0.35f else 0.4f)+i*p.textSize*1.15f,p)}
   return b
  }
 }
}
