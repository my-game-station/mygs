package app.mygs.phone.shots

import app.mygs.core.hosts.PairedHost
import app.mygs.core.hosts.WakeInterface
import app.mygs.core.library.Game
import app.mygs.core.library.GameFacts
import app.mygs.core.library.TvJobExtension
import app.mygs.core.library.TvJobStage
import app.mygs.core.library.GameJob
import app.mygs.core.library.HostStatus
import app.mygs.core.library.HostView
import app.mygs.core.library.NowPlaying
import org.json.JSONArray
import org.json.JSONObject

/** The made-up hosts, games, questions and pages of the review pictures. No name here is a real game, person or address. */
object Made {
 const val LONG="The Extraordinarily Long Voyage of Captain Marrowind: Definitive Anniversary Edition"
 private const val ABOUT="A quiet village at the edge of the pines has lost its lights. Walk its roads, repair the old station and find out who turned them off. " +
  "Every evening the woods change, and so do the people you meet. Build a camp, trade what you find and choose whom to trust."
 /** A file `nologo` in the output folder leaves the logos out, should reading one end the test process. */
 private val LOGOS=!java.io.File(System.getProperty("joinShots")?:".","nologo").exists()
 fun id(n:Int)="%064x".format(n)
 private val NAMES=listOf("Hollow Pines","Starfall Rally","Tide Runner","Ember Keep",LONG,"Kite","Paper Moons","Iron Orchard","Low Orbit","Mira and the Deep","Night Ferry","Old Copper Road","Quartz","Red Lantern","Salt & Smoke","Tiny Harbour","Under Glass","Velvet Static","Wild Meridian","Zero Bloom","حكاية الواحة","Arc Light","Bright Fathoms","Cinder")
 private val job={n:Int,kind:String,state:String,f:Float?->GameJob(kind,"steam","steam:$n",state,"","","",f,1.0,n.toLong(),id="j$n",category="downloads")}
 private fun game(host:String,n:Int,name:String=NAMES[n],installed:Boolean=true,ready:Boolean=installed,running:Boolean=false,source:String="steam",change:(Game)->Game={it})=
  change(Game(host,id(n+1+if(host=="den")0 else 100),name,name,installed,ready,running,source,LOGOS&&n%4!=3,"$n",
   facts=GameFacts(if(n%5==4)"" else ABOUT,"1.${n}.2",(n+3)*1_700_000_000L,"",if(n%6==5)"" else "20${10+n}",if(n%6==5)emptyList() else listOf("Adventure","Puzzle")),
   favorite=n==2||n==7,marks=true,lastPlayed=1_790_000_000L-n*86_400L,playSecs=n*5400L,isNew=n==8,storeUpdate=n==9,store=source,installCapabilities=listOf("install","uninstall"),forYou=100.0-n))
 private fun host(id:String,name:String,wake:Boolean=false)=PairedHost(id,name,"192.0.2.${id.length}:9",ByteArray(0),wake=if(wake)listOf(WakeInterface("02:00:00:00:00:01",true)) else null,quiet=true)

 /** One host with every state a tile can have in its first rows. */
 fun library(count:Int=NAMES.size,running:Boolean=false):HostView=HostView(host("den","GamingPc"),HostStatus.ONLINE,(0 until count).map{n->when(n){
  1->game("den",n,running=running)
  3->game("den",n,installed=false)
  5->game("den",n,installed=false)
  6->game("den",n,installed=false)
  10->game("den",n,installed=false)
  11->game("den",n){it.copy(variantKind="demo")}
  12->game("den",n,source="epic")
  13->game("den",n,source="gog")
  14->game("den",n,ready=false){it.copy(facts=it.facts.copy(reason="Needs its disc"))}
  15->game("den",n,installed=false)
  16->game("den",n){it.copy(hidden=true)}
  else->game("den",n)
 }},libraryKnown=true,jobs=listOf(job(5,"download","running",0.42f),job(6,"download","paused_by_user",0.7f),job(10,"download","queued",null),job(15,"download","failed",0.2f),job(17,"uninstall","running",null)))
 /** Recomps on their host: two wait for their game file or first setup, one sets up without a value, one with one. */
 fun setup():World{
  val state=mapOf(2 to "needs_input",7 to "not_built",0 to "not_built",4 to "not_built")
  val one=library(12)
  fun build(n:Int,f:Float?)=GameJob("extension","","","running","","","",f,2.0,n.toLong(),id="s$n",category="game",stage=TvJobStage(1,3,"Recompiling",null,null),extension=TvJobExtension("build",NAMES[n],id(n+1)))
  return World(listOf(one.copy(games=one.games.mapIndexed{n,g->state[n]?.let{g.copy(installed=false,ready=false,installState=it)}?:g},jobs=one.jobs+build(0,null)+build(4,0.65f))))
 }
 /** Covers of other shapes than two to three. */
 fun shapes()=World(listOf(HostView(host("den","GamingPc"),HostStatus.ONLINE,listOf("Square cover","Three to four","Wide cover").mapIndexed{i,n->game("den",i,n)},libraryKnown=true)))
 /** Every invented game, all of them here and ready. */
 fun invented()=World(listOf(HostView(host("den","Living room PC"),HostStatus.ONLINE,Invented.all.mapIndexed{n,g->
  game("den",n%NAMES.size,g.title,installed=true,source=listOf("steam","epic","gog","amazon")[n%4]){it.copy(id=id(n+201),hasLogo=true,isNew=false,storeUpdate=false,favorite=n==3,forYou=100.0-n,lastPlayed=1_790_000_000L-n*86_400L,
   facts=it.facts.copy(year="2026",description=g.about,genres=listOf(g.kind)))}},libraryKnown=true)))
 /** One white game among dark ones. */
 fun whiteAndDark()=World(listOf(HostView(host("den","GamingPc"),HostStatus.ONLINE,(0..11).map{game("den",it,if(it==0)"White one" else "Dark $it")},libraryKnown=true)))
 /** Every store's mark on a white cover and on a coloured one, installed and not, then titles from two and three stores. */
 fun marks():World{
  val stores=listOf("steam","epicgames","gog","amazon","kytyps5","astroport","local")
  fun one(host:String,n:Int,name:String,source:String,installed:Boolean=true)=game(host,n,name,installed=installed,source=source){it.copy(forYou=1000.0-n,isNew=false,favorite=false,storeUpdate=false)}
  val den=stores.mapIndexed{i,s->one("den",i,"White $s",s)}+stores.mapIndexed{i,s->one("den",20+i,s,s)}+stores.take(4).mapIndexed{i,s->one("den",40+i,"White off $s",s,installed=false)}+
   listOf(one("den",10,"White two stores","steam"),one("den",11,"White three stores","steam"),one("den",12,"White twice Steam","steam"),one("den",13,"Two stores","gog"))
  val other=listOf(one("laptop1",10,"White two stores","gog"),one("laptop1",11,"White three stores","epicgames"),one("laptop1",14,"White three stores","gog"),one("laptop1",12,"White twice Steam","steam"),one("laptop1",13,"Two stores","epicgames"))
  return World(listOf(HostView(host("den","GamingPc"),HostStatus.ONLINE,den,libraryKnown=true),HostView(host("laptop1","studybook"),HostStatus.ONLINE,other,libraryKnown=true)))
 }
 fun second(status:HostStatus=HostStatus.ONLINE,wake:Boolean=false)=HostView(host("laptop1","studybook",wake),status,listOf(game("laptop1",0),game("laptop1",4),game("laptop1",18)),libraryKnown=true)
 fun offline()=library().copy(status=HostStatus.OFFLINE,host=host("den","GamingPc",wake=true),jobs=emptyList())

 val ONE=World(listOf(library()))
 val TWO=World(listOf(library(),second()))
 fun playing(yours:Boolean=false,players:Int=1,screen:String="Living room")=World(listOf(library(running=true),second()),listOf(NowPlaying("den",id(2),screen,"d",yours,false)),
  roster="""{"state":"running","instance":"i1","game":"Starfall Rally","host":"GamingPc","screen":"$screen","screen_yours":$yours,"roster_revision":1,"players":[${(1..players).joinToString{"""{"player":$it,"family":"${listOf("xbox","dualsense","generic","xbox")[it-1]}","device":"${listOf("Living room","Pixel","A device with a very long name","studybook")[it-1]}","yours":${it==2},"host":false}"""}}]}""")

 private const val ME=""""me":{"id":"me","name":"Pixel","kind":"phone"},"version":1"""
 private const val MEMBERS=""""group":{"id":"g","name":"Home","members":[{"id":"me","name":"Pixel","kind":"phone","online":true,"this":true},{"id":"den","name":"GamingPc","kind":"computer","online":true,"color":"#ff6b6b"},{"id":"laptop1","name":"studybook","kind":"computer","online":false,"color":"#4c8dff"},{"id":"tv","name":"Living room","kind":"tv","online":true},{"id":"tab","name":"The tablet in the kitchen by the window","kind":"tablet","online":false}]}"""
 const val PADS="""{"pads":[{"id":"1","name":"Xbox 360 Controller","family":"xbox_360","connection":"usb"},{"id":"2","name":"DualShock 4","family":"dualshock4","connection":"bluetooth","battery":15},{"id":"3","name":"DualSense Wireless Controller","family":"dualsense","connection":"bluetooth","battery":85,"charging":true}]}"""
 const val ALONE="{$ME}"
 const val GROUP="{$ME,$MEMBERS}"
 const val ASKING="""{$ME,$MEMBERS,"outgoing":{"request":"o","digits":42,"to":"denlaptop","expires_in":100}}"""
 const val REFUSED="""{$ME,"outgoing":{"request":"o","digits":null,"to":"GamingPc","expires_in":0,"refused":"busy"}}"""
 const val REMOVED="""{$ME,"removed":true}"""
 const val INVITED="""{$ME,"incoming":[{"request":"r","name":"GamingPc","kind":"computer","choices":[17,42,88],"expires_in":100,"group":"Home"}]}"""
 const val JOINING="""{$ME,$MEMBERS,"incoming":[{"request":"r","name":"denlaptop","kind":"computer","choices":[17,42,88],"expires_in":100}]}"""
 const val NEARBY="""{"rows":[{"type":"device","device_id":"n1","name":"denlaptop","kind":"computer"},{"type":"device","device_id":"n2","name":"The old laptop in the workshop upstairs","kind":"computer"},{"type":"group","group_id":"g2","group_name":"Home","devices":3}]}"""
 const val EXTENSIONS="""{"extensions":[{"id":"madebox","name":"Madebox","version":"2.1","status":"ready"},{"id":"other","name":"An extension with quite a long name","version":"0.9","status":"broken"},{"id":"third","name":"Third","version":"1.0","status":"ready","disabled":true}]}"""

 private fun choice(id:String,label:String,role:String="normal",default:Boolean=false,locked:Boolean=false)=JSONObject().put("id",id).put("label",label).put("role",role).put("default",default).put("locked",locked)
 private fun ask(id:String,form:String,mine:Boolean,title:String,choices:List<JSONObject>,body:String?=null,game:Boolean=false,minutes:Int=0,items:String?=null)=
  JSONObject().put("id",id).put("revision",1).put("created",System.currentTimeMillis()-minutes*60_000L).put("hold",false).put("mine",mine).put("present",form).also{o->
   if(game)o.put("game",id(1)).put("game_title","Hollow Pines")
   o.put("question",JSONObject().put("id",id).put("title",title).put("choices",JSONArray(choices)).also{q->body?.let{q.put("body",it)};items?.let{q.put("items",JSONArray(it))}})
  }
 fun usb(ar:Boolean)=ask("usb","toast",false,if(ar)"يريد Tablet استخدام G29 Driving Force Racing Wheel" else "Tablet wants to use G29 Driving Force Racing Wheel",listOf(choice("deny",if(ar)"رفض" else "Deny","safe",true),choice("allow",if(ar)"سماح" else "Allow")))
 fun saves(ar:Boolean)=ask("saves","window",true,if(ar)"إزالة ملفات الحفظ أيضًا؟" else "Remove saves too?",listOf(choice("keep",if(ar)"لا" else "No","safe",true),choice("delete",if(ar)"نعم" else "Yes","danger")),game=true,minutes=5)
 fun three()=ask("proton","toast_open",false,"Proton 9 is not installed",listOf(choice("default","Use default (Proton-CachyOS 11.0-20261015)","safe",true),choice("download","Download Proton 9",locked=true),choice("cancel","Cancel")),game=true,minutes=12)
 fun fillIn()=ask("pick","window",true,"What should the profile be called?",listOf(choice("ok","Create","safe",true),choice("no","Cancel")),items="""[{"id":"name","kind":"text","label":"Name","default":"Home","max_len":32},{"id":"cloud","kind":"switch","label":"Keep a copy on this device","default":true}]""")
 fun long()=ask("long","window",true,"Download the high resolution texture and voice files for this game before it starts for the first time on this device?",
  listOf(choice("a","Download everything now and start the game when it has finished"),choice("b","Start the game without them and ask me again next time I play","safe",true),choice("c","Never ask about these files again"),choice("d","Remove the game","danger")),"4.2 GB from the publisher. The licence of the publisher applies.",game=true)
 val EVENTS get()=System.currentTimeMillis().let{now->"""{"items":[{"id":"1","kind":"event","severity":"info","title":"Download finished: Tide Runner","body":"","created":${now-1_200_000},"updated":${now-1_200_000},"count":1,"action":"open_job"},
  {"id":"2","kind":"event","severity":"warning","title":"Ember Keep could not update","body":"","created":${now-7_200_000},"updated":${now-7_200_000},"count":1,"action":"open_job"},
  {"id":"3","kind":"event","severity":"error","title":"The disk that holds your games on this host is almost full, so new downloads wait","body":"","created":${now-90_000_000},"updated":${now-90_000_000},"count":3}]}"""}

 /** A game page with every kind of row a source can send. */
 fun page(n:Int=0)="""{"revision":"p","game":"${id(n+1)}","source":{"kind":"extension","id":"madebox","name":"Madebox","roles":["emulator"]},"sections":[
  {"id":"hero","surface":"hero","revision":"1","items":[{"id":"updater","kind":"button","label":"Open the level editor","remote":true}]},
  {"id":"news","surface":"banner","title":"Update ready","revision":"1","items":[{"id":"note","kind":"info","label":"Version 1.4 is out","text":"It adds two chapters and fixes the crash at the lighthouse."}]},
  {"id":"cards","surface":"panel","tab":"about","title":"Achievements","revision":"1","items":[{"id":"a","kind":"cards","label":"12 of 40","cards":[{"label":"First light","unlocked":true,"tier":"bronze","unlocked_at":"2026-12-01T10:00:00Z","description":"Repair the station"},{"label":"A very long achievement name that needs room","unlocked":false,"percent":3.2,"description":"Walk every road of the village in one evening without a lamp"},{"label":"Secret","unlocked":false,"hidden":true,"percent":1.0}]},{"id":"r","kind":"rows","label":"Saves","rows":[{"label":"Last saved","value":"Yesterday, 21:40"},{"label":"Slots","value":"3 of 10"}]}]},
  {"id":"display","surface":"panel","tab":"display","title":"Picture","revision":"1","items":[
   {"id":"vsync","kind":"switch","label":"Sync","scope":"game_on_device","value":true,"from":"game_on_device","reach":"anywhere"},
   {"id":"scale","kind":"choice","label":"Internal resolution","scope":"game_on_device","value":"2","from":"default","reach":"anywhere","options":[{"value":"1","label":"Native"},{"value":"2","label":"2x (2560 x 1440)"},{"value":"4","label":"4x (5120 x 2880)"}]},
   {"id":"sharp","kind":"slider","label":"Sharpness","scope":"game_on_device","value":40,"min":0,"max":100,"step":5,"unit":"%","reach":"anywhere","restart":"game"},
   {"id":"locked","kind":"switch","label":"Shader cache","scope":"host","value":true,"disabled_reason":"Only on GamingPc","reach":"host"}]},
  {"id":"mods","surface":"panel","tab":"mods","title":"Cheats","revision":"1","items":[
   {"id":"cheats","kind":"toggle_list","label":"Cheats","scope":"game","value":["0"],"reach":"anywhere","entries":[{"id":"0","label":"Endless lamp oil"},{"id":"1","label":"Every road open from the start, including the one to the lighthouse"}]},
   {"id":"seed","kind":"text","label":"World seed","scope":"game","value":"lantern","reach":"anywhere"},
   {"id":"lives","kind":"number","label":"Lives","scope":"game","value":3,"min":1,"max":99,"reach":"anywhere"},
   {"id":"tint","kind":"colour","label":"Lamp colour","scope":"game","value":"#ffcc88","reach":"anywhere"},
   {"id":"fetch","kind":"button","label":"Fetch cheats","remote":true}]},
  {"id":"src","surface":"panel","tab":"source","title":"Madebox","revision":"1","items":[
   {"id":"core","kind":"choice","label":"Core","scope":"game","value":"fast","reach":"anywhere","options":[{"value":"fast","label":"Fast"},{"value":"exact","label":"Exact"}]},
   {"id":"wipe","kind":"button","label":"Clear the cache","remote":true,"danger":true,"confirm":"Clear the cache of Hollow Pines?"}]}]}"""

 /** What to paint as [kind] of [game]: the kind, a number for its colours, its name. */
 fun art(game:Game,kind:String):String?=if(game.name=="Quartz")null else "$kind\n${game.id.takeLast(4).toInt(16)}\n${game.name}"
}
