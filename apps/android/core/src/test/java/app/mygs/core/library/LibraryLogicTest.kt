package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.hosts.*
import app.mygs.core.panel.*
import app.mygs.core.settings.*

/** Titles, the shelf's filters and the game panel's parsing: the rules the TV takes from the desktop. */
class LibraryLogicTest {
 private fun game(host:String,id:Char,name:String,key:String="name:${name.lowercase()}",source:String="steam",sourceId:String="",installed:Boolean=true,ready:Boolean=installed,
  running:Boolean=false,kind:String="",parent:String="",identity:String="",edition:String="",favorite:Boolean=false,hidden:Boolean=false)=
  Game(host,id.toString().repeat(64),name,key,installed,ready,running,source,false,sourceId,GameFacts(),kind,parent,identity,edition,favorite,hidden,true)
 private fun names(groups:List<List<Game>>)=groups.map{g->g.map{it.name}}
 private val all:(String)->Boolean={true}
 private val noJobs:(String)->List<GameJob> ={emptyList()}
 private fun titles(vararg games:Game)=buildTitles(games.toList())

 @Test fun a_title_that_did_not_change_keeps_its_instance(){
  val first=titles(game("a",'1',"Alpha"),game("a",'2',"Beta"))
  // A host's new answer parses every game again: equal copies keep the title, a changed one does not.
  val next=buildTitles(listOf(game("a",'1',"Alpha"),game("a",'2',"Beta",running=true)),first)
  assertTrue(first[0]===next[0])
  assertFalse(first[1]===next[1])
  assertTrue(next[1].running)
 }

 @Test fun the_library_reads_local_play_separately_from_streaming(){
  val (games,busy)=parseLibrary("den","""{"pc_busy":true,"games":[
   {"id":"${"a".repeat(64)}","name":"Local","running":false,"local_running":true},
   {"id":"${"b".repeat(64)}","name":"Stream","running":true},
   {"id":"${"c".repeat(64)}","name":"Idle"}
  ]}""")
  val (local,stream,idle)=games
  assertTrue(busy)
  assertTrue(local.playedOnHost)
  assertFalse(local.running)
  assertTrue(local.isPlaying)
  assertFalse(stream.playedOnHost)
  assertTrue(stream.isPlaying)
  assertFalse(idle.isPlaying)
 }

 @Test fun a_game_playing_on_its_host_leads_the_library_and_names_itself_on_devices(){
  val den=PairedHost("den","Den","1.1.1.1:1",byteArrayOf(1))
  val alpha=game("den",'1',"Alpha")
  val zelda=game("den",'2',"Zelda").copy(playedOnHost=true)
  val other=zelda.copy(hostId="study",playedOnHost=false)
  val view=HostView(den,HostStatus.ONLINE,listOf(alpha,zelda),busy=true)
  val merged=mergeTitles(listOf(view,HostView(den.copy(id="study"),HostStatus.ONLINE,listOf(other))))
  assertEquals(listOf("Zelda","Alpha"),merged.map{it.name})
  val sorted=shelf(merged.reversed(),Filters(),all,noJobs,playFirst=listOf(other.copyKey))
  assertEquals(listOf(zelda,alpha),sorted.map{it.game})
  assertEquals("Playing Zelda",hostLine(view))
 }

 @Test fun games_that_share_an_id_a_title_key_or_an_identity_are_one_title(){
  val groups=groupTitles(listOf(
   game("a",'1',"Zelda"),game("b",'1',"Zelda"),                                   // the same game on two hosts
   game("a",'2',"The Last of Us",identity="igdb:9"),game("a",'3',"TLOU Remastered",key="name:tlou",identity="igdb:9"),
   game("a",'4',"Hades"),game("b",'5',"Hades",source="epic"),                     // two stores, one cleaned name
   game("a",'6',"Celeste"),
  ))
  assertEquals(listOf(listOf("Zelda","Zelda"),listOf("The Last of Us","TLOU Remastered"),listOf("Hades","Hades"),listOf("Celeste")),names(groups))
  // A host from before title keys links by the name itself.
  assertEquals(1,groupTitles(listOf(game("a",'1',"Doom",key=""),game("b",'2',"DOOM",key=""))).size)
 }

 @Test fun a_demo_joins_its_full_game_and_a_test_build_joins_nothing(){
  val full=game("a",'1',"Half-Life 2",sourceId="220")
  val demo=game("b",'2',"Half-Life 2: Demo",key="name:half life 2 demo",sourceId="219",kind="demo",parent="220")
  val orphan=game("a",'3',"Portal Demo",key="name:portal",sourceId="410",kind="demo",parent="400")
  val test=game("a",'4',"Half-Life 2",sourceId="221",kind="test")
  val otherStore=game("a",'5',"Other",source="epic",sourceId="220")
  val groups=groupTitles(listOf(full,demo,orphan,test,otherStore))
  assertEquals(listOf(listOf("Half-Life 2","Half-Life 2: Demo"),listOf("Portal Demo"),listOf("Half-Life 2"),listOf("Other")),names(groups))
  // The title's key does not depend on the order its copies arrive in.
  assertEquals(buildTitles(listOf(full,demo))[0].key,buildTitles(listOf(demo,full))[0].key)
 }

 @Test fun a_title_keeps_its_key_when_a_copy_on_another_host_arrives(){
  fun view(id:String,vararg games:Game)=HostView(PairedHost(id,id,"1.1.1.1:1",byteArrayOf(1)),HostStatus.ONLINE,games.toList())
  val pc=game("a",'1',"Zelda");val laptop=game("b",'1',"Zelda")
  val a="a:"+"1".repeat(64);val b="b:"+"1".repeat(64)
  // Only the laptop has answered: the title goes by its copy.
  val first=mergeTitles(listOf(view("a"),view("b",laptop)))
  assertEquals(b,first[0].key)
  // The PC answers later with the smaller copy key: the open page and the focused tile keep theirs.
  assertEquals(b,mergeTitles(listOf(view("a",pc),view("b",laptop)),first)[0].key)
  assertEquals(a,mergeTitles(listOf(view("a",pc),view("b",laptop)))[0].key)
  // The keyed copy leaves (its host is removed): the title goes by a copy it still has, and the
  // game page opened with the old key follows the game under that key.
  val left=mergeTitles(listOf(view("a",pc)),first)
  assertEquals(a,left[0].key)
  val page=titleFor(left,b)!!
  assertEquals(b,page.key);assertEquals(listOf(pc),page.copies)
  assertEquals(a,titleFor(left,a)!!.key)
  assertNull(titleFor(left,"b:"+"9".repeat(64)))
  // A title from two stores whose keyed host leaves: no copy has the id in its key, so the page
  // follows the copies it showed, and a page that showed none of them does not.
  val steam=game("b",'2',"Hades");val epic=game("c",'3',"Hades",source="epic")
  val both=mergeTitles(listOf(view("b",steam),view("c",epic)))
  val gone=mergeTitles(listOf(view("b"),view("c",epic)),both)
  assertEquals("b:"+"2".repeat(64),both[0].key);assertNull(titleFor(gone,both[0].key))
  val kept=titleFor(gone,both[0].key,both[0].copies.mapTo(HashSet()){it.id})!!
  assertEquals(both[0].key,kept.key);assertEquals(listOf(epic),kept.copies)
 }

 @Test fun a_host_that_moved_keeps_its_games_and_a_new_one_starts_fresh(){
  val den=PairedHost("a","Den","1.1.1.1:1",byteArrayOf(1))
  val had=HostView(den,HostStatus.ONLINE,listOf(game("a",'1',"Zelda")),"e1",true,listOf(GameJob("download","steam","B","running","","","",0.5f,1.0,1)))
  // Found at another address: what it had stays, so its titles keep their keys, and the next poll asks in full.
  val moved=den.copy(address="1.1.1.2:1")
  assertEquals(had.copy(host=moved,etag=null),carried(had,moved))
  // Renamed: nothing else changes. New: nothing is kept.
  assertEquals(had.copy(host=den.copy(name="Study")),carried(had,den.copy(name="Study")))
  assertEquals(HostView(den),carried(null,den))
 }

 @Test fun a_mark_asks_the_hosts_that_can_answer_and_names_those_that_keep_it_from_holding(){
  val den=game("den",'1',"Hades");val deck=game("deck",'2',"Hades",source="epic");val old=game("old",'3',"Hades").copy(marks=false)
  val copies=listOf(den,deck,old)
  // A host known to be offline, or from before marks, is not asked.
  assertEquals(listOf(den),markAsked(copies){it!="deck"})
  // Setting a mark holds when one copy took it; when none did, every host is named.
  assertEquals(emptyList<String>(),markBlockers(copies,listOf(den),true){it.favorite})
  assertEquals(listOf("den","deck","old"),markBlockers(copies,emptyList(),true){it.favorite})
  // Clearing it needs every copy that has it: the host that still does is named, not the one that saved.
  val liked=listOf(den.copy(favorite=true),deck.copy(favorite=true),old)
  assertEquals(listOf("deck"),markBlockers(liked,listOf(liked[0]),false){it.favorite})
  assertEquals(emptyList<String>(),markBlockers(listOf(liked[0],deck,old),listOf(liked[0]),false){it.favorite})
  // Hidden goes by its own mark.
  assertEquals(emptyList<String>(),markBlockers(liked,listOf(liked[0]),false){it.hidden})
 }

 @Test fun remembered_copy_wins_and_returns_after_its_host_is_offline(){
  val den=game("den",'1',"Hades")
  val deck=den.copy(hostId="deck")
  val title=buildTitles(listOf(den,deck)).single()
  val saved=listOf(deck.copyKey)
  val online=mutableSetOf("den","deck")

  assertEquals(deck,title.best(saved,online::contains))
  assertEquals(listOf(deck,den),variantOrder(title.copies,saved,online::contains))
  assertEquals(deck,shelf(listOf(title),Filters(),online::contains,noJobs,playFirst=saved).single().game)
  online.remove("deck")
  assertEquals(den,title.best(saved,online::contains))
  assertEquals(den,shelf(listOf(title),Filters(),online::contains,noJobs,playFirst=saved).single().game)
  online.clear()
  assertEquals(deck,title.best(saved,online::contains))
  online.addAll(listOf("den","deck"))
  assertEquals(deck,title.best(saved,online::contains))
 }

 @Test fun a_running_copy_wins_over_the_remembered_copy(){
  val den=game("den",'1',"Hades",running=true)
  val deck=den.copy(hostId="deck",running=false)
  assertEquals(den,playsFirst(listOf(den,deck),listOf(deck.copyKey),all))
 }

 @Test fun remembering_a_new_copy_replaces_the_old_one_for_its_title(){
  val den=game("den",'1',"Hades")
  val deck=den.copy(hostId="deck")
  val title=buildTitles(listOf(den,deck)).single()
  val unrelated="other:game"
  val saved=choosePlaysFirst(listOf(unrelated,den.copyKey),title,deck)
  assertEquals(listOf(deck.copyKey,unrelated),saved)
  assertEquals(listOf(unrelated),choosePlaysFirst(saved,title.copy(copies=listOf(deck)),deck))
 }

 @Test fun the_default_order_prefers_a_full_copy_that_is_installed_or_can_be(){
  val demo=game("a",'2',"X Demo",kind="demo")
  val full=game("a",'1',"X",sourceId="10",installed=false)
  assertEquals(full,playsFirst(listOf(demo,full),online=all))
  assertEquals(demo,playsFirst(listOf(demo,full),listOf(demo.copyKey),all))
  // A full copy that cannot be installed leaves the installed demo first.
  assertEquals("X Demo",playsFirst(listOf(demo,full.copy(sourceId="")),online=all).name)
  // A copy on an offline host plays first only when none is online; a running copy always does.
  val den=game("den",'3',"X");val deck=game("deck",'4',"X",installed=false)
  assertEquals("deck",playsFirst(listOf(den,deck)){it=="deck"}.hostId)
  assertEquals("den",playsFirst(listOf(den,deck)){false}.hostId)
  assertEquals("den",playsFirst(listOf(den.copy(running=true),deck)){it=="deck"}.hostId)
  assertEquals(listOf("deck","den"),variantOrder(listOf(den,deck)){it=="deck"}.map{it.hostId})
 }

 @Test fun the_shelf_leaves_out_demos_tests_and_hidden_games_as_the_desktop_does(){
  val list=titles(
   game("a",'1',"Astro",sourceId="1"),game("a",'2',"Astro Demo",key="name:astro demo",sourceId="2",kind="demo",parent="1"),
   game("a",'3',"Lone Demo",kind="demo"),game("a",'4',"Game Test Server",kind="test"),
   game("a",'5',"Tutorial",hidden=true),game("a",'6',"Portal"),
  )
  fun shown(f:Filters)=shelf(list,f,all,noJobs).map{it.game.name}
  assertEquals(listOf("Astro","Portal"),shown(Filters()))
  // Demos and test versions: each its own tile; a demo of a game in the library stays a copy of it.
  assertEquals(listOf("Astro","Game Test Server","Lone Demo","Portal"),shown(Filters(extras=true)))
  assertEquals(listOf("Tutorial"),shown(Filters(show=Show.HIDDEN)))
  assertEquals(listOf("Astro","Portal","Tutorial"),shown(Filters(show=Show.ALL)))
  assertEquals(2,list[0].copies.size)
 }

 @Test fun favorites_and_hide_go_by_the_title_and_the_other_filters_by_copy(){
  val steam=game("den",'1',"Hades",favorite=true)
  val epic=game("deck",'2',"Hades",source="epic",installed=false)
  val list=titles(steam,epic,game("den",'3',"Celeste"),game("deck",'4',"Braid",installed=false))
  fun shown(f:Filters)=shelf(list,f,all,noJobs).map{"${it.game.name}@${it.game.hostId}"}
  assertEquals(listOf("Hades@den"),shown(Filters(favorites=true)))
  // A title stays when any copy passes, and its tile shows the passing copy.
  assertEquals(listOf("Hades@deck"),shown(Filters(source="epic")))
  assertEquals(listOf("Braid@deck","Hades@deck"),shown(Filters(host="deck")))
  assertEquals(listOf("Celeste@den","Hades@den"),shown(Filters(status=Status.READY)))
  // One hidden copy hides the title.
  val hidden=titles(steam,epic.copy(hidden=true))
  assertTrue(hidden[0].hidden&&hidden[0].favorite)
  assertEquals(emptyList<Shown>(),shelf(hidden,Filters(),all,noJobs))
 }

 @Test fun never_played_keeps_titles_with_no_play_record_on_any_copy(){
  val list=titles(game("den",'1',"Hades"),game("deck",'2',"Hades",source="epic").copy(playSecs=60),
   game("den",'3',"Celeste").copy(lastPlayed=5),game("den",'4',"Braid",favorite=true),game("den",'5',"Portal"))
  fun shown(f:Filters)=shelf(list,f,all,noJobs).map{it.game.name}
  assertEquals(listOf("Braid","Portal"),shown(Filters(neverPlayed=true)))
  // Tags combine.
  assertEquals(listOf("Braid"),shown(Filters(neverPlayed=true,favorites=true)))
  assertEquals(listOf("Celeste","Braid","Hades","Portal"),shown(Filters()))
 }

 @Test fun status_follows_the_tile_installed_downloading_offline_or_not_installed(){
  val installed=game("a",'1',"A");val missing=game("a",'2',"B",sourceId="B",installed=false)
  val job=GameJob("download","steam","B","running","","","",0.5f,1.0,1,category="downloads")
  assertEquals(0,shelfRank(installed,true,null));assertEquals(3,shelfRank(installed,false,null))
  assertEquals(2,shelfRank(missing,true,job));assertEquals(4,shelfRank(missing,true,null))
  // An uninstall is not a download: the game stays where it stands.
  assertEquals(4,shelfRank(missing,true,job.copy(kind="uninstall")))
  val list=titles(installed,missing)
  assertEquals(listOf("B"),shelf(list,Filters(status=Status.DOWNLOADING),all,jobs={listOf(job)}).map{it.game.name})
  // A game on an offline host is not ready and is only in All games.
  assertEquals(emptyList<Shown>(),shelf(list,Filters(status=Status.READY),{false},noJobs))
  assertEquals(2,shelf(list,Filters(),{false},noJobs).size)
 }

 /** A game that is on its host but not set up stands just after the playable ones. */
 @Test fun a_game_that_needs_its_setup_stands_between_playable_and_the_rest(){
  val port=game("a",'2',"B",installed=false).copy(installState="not_built")
  val list=titles(game("a",'1',"Z"),port,game("a",'3',"C",installed=false).copy(installState="needs_input",needs="your game file"),game("a",'4',"A",sourceId="A",installed=false))
  assertEquals(listOf("Z","B","C","A"),shelf(list,Filters(sort=Sort.AZ),all,noJobs).map{it.game.name})
  assertEquals(listOf("Z"),shelf(list,Filters(status=Status.READY),all,noJobs).map{it.game.name})
  // Its setup runs as a job of the game: it stays where it is. Its host is offline: nobody can set it up now.
  for(category in listOf("game","downloads"))assertEquals(1,shelfRank(port,true,GameJob("extension","","","running","","","",null,1.0,1,category=category)))
  assertEquals(3,shelfRank(port,false,null))
  // A stale build still plays.
  assertEquals(0,shelfRank(game("a",'5',"D").copy(installState="stale"),true,null))
 }

 @Test fun a_playable_copy_leads_and_a_copy_to_set_up_comes_before_one_to_download(){
  val store=game("a",'1',"Mario",sourceId="1",installed=false);val port=game("a",'2',"Mario",source="recomp",installed=false).copy(installState="needs_input")
  assertEquals(port,playsFirst(listOf(store,port)){true})
  assertEquals("ready",store.copy(installed=true,ready=true),playsFirst(listOf(port,store.copy(installed=true,ready=true))){true})
  // The owner's own choice of copy wins, also for the one that needs its setup.
  val ready=store.copy(installed=true,ready=true);assertEquals(port,playsFirst(listOf(ready,port),listOf(port.copyKey)){true})
  // The title then still counts as playable.
  fun tile(vararg copies:Game)=shelf(listOf(Title("k","Mario",copies.toList())),Filters(),all,noJobs,playFirst=listOf(port.copyKey)).single()
  assertEquals(port to false,tile(ready,port).let{it.game to it.needsSetup})
  assertEquals(port to true,tile(store,port).let{it.game to it.needsSetup})
 }

 @Test fun z_to_a_turns_the_names_around_inside_installed_and_not_installed(){
  val list=mergeTitles(listOf(HostView(PairedHost("a","Den","1.1.1.1:1",byteArrayOf(1)),HostStatus.ONLINE,
   listOf(game("a",'1',"Alpha"),game("a",'2',"Beta"),game("a",'3',"Aaa",installed=false),game("a",'4',"Zzz",installed=false)))))
  assertEquals(listOf("Alpha","Beta","Aaa","Zzz"),shelf(list,Filters(),all,noJobs).map{it.game.name})
  assertEquals(listOf("Beta","Alpha","Zzz","Aaa"),shelf(list,Filters(sort=Sort.ZA),all,noJobs).map{it.game.name})
 }

 @Test fun tiles_are_ordered_by_the_copy_they_show_not_by_the_titles_other_copies(){
  // Alpha and Mid are installed on den only; Zulu is the one game installed on deck.
  val list=titles(
   game("den",'1',"Alpha"),game("deck",'1',"Alpha",installed=false),game("den",'2',"Mid"),game("deck",'2',"Mid",installed=false),
   game("deck",'3',"Zulu"),game("deck",'4',"Beta",installed=false),
  )
  fun shown(f:Filters,online:(String)->Boolean=all)=shelf(list,f,online,noJobs).map{"${it.game.name}@${it.game.hostId}"}
  // Host = deck: its installed game first, whatever the names and whatever den has.
  assertEquals(listOf("Zulu@deck","Alpha@deck","Beta@deck","Mid@deck"),shown(Filters(host="deck")))
  assertEquals(listOf("Zulu@deck","Mid@deck","Beta@deck","Alpha@deck"),shown(Filters(host="deck",sort=Sort.ZA)))
  // With den offline the tiles show deck's copies, which are not installed: they come after Zulu.
  assertEquals(listOf("Zulu@deck","Alpha@deck","Beta@deck","Mid@deck"),shown(Filters()){it=="deck"})
  // A running copy is first of all.
  val running=titles(game("den",'1',"Alpha"),game("den",'2',"Mid",running=true))
  assertEquals(listOf("Mid","Alpha"),shelf(running,Filters(),all,noJobs).map{it.game.name})
 }

 @Test fun last_played_puts_the_latest_started_title_first_and_the_never_played_last_by_name(){
  val (games,_)=parseLibrary("h","{\"games\":[{\"id\":\"${"a".repeat(64)}\",\"name\":\"Old\",\"last_played\":100},{\"id\":\"${"b".repeat(64)}\",\"name\":\"Never\"}]}")
  assertEquals(listOf(100L,0L),games.map{it.lastPlayed})
  val list=titles(
   game("den",'1',"Zed"),game("den",'2',"Beta").copy(lastPlayed=100),game("deck",'2',"Beta").copy(lastPlayed=300),
   game("den",'3',"Alpha"),game("den",'4',"Mid").copy(lastPlayed=200),game("den",'5',"Run",running=true),
  )
  // A title is as recent as its latest copy; a running game stays first.
  assertEquals(listOf("Run","Beta","Mid","Alpha","Zed"),shelf(list,Filters(sort=Sort.RECENT),all,noJobs).map{it.game.name})
  // Launcher row tools also sort by play time.
  assertEquals(listOf(Sort.FOR_YOU,Sort.AZ,Sort.ZA,Sort.RECENT,Sort.PLAY_TIME),TV_SORTS)
 }

 @Test fun the_play_record_sorts_by_play_time_and_rating_and_reads_from_the_library(){
  val (games,_)=parseLibrary("h","{\"games\":[{\"id\":\"${"a".repeat(64)}\",\"name\":\"Old\",\"play_secs\":7500,\"play_status\":\"beaten\",\"play_rating\":4},{\"id\":\"${"b".repeat(64)}\",\"name\":\"Never\",\"play_rating\":9}]}")
  assertEquals(listOf(7500L,0L),games.map{it.playSecs})
  assertEquals(listOf("beaten",""),games.map{it.playStatus})
  assertEquals("a rating outside 1 to 5 is none",listOf(4,0),games.map{it.playRating})
  val list=titles(
   game("den",'1',"Zed"),game("den",'2',"Beta").copy(playSecs=100,playRating=5),game("deck",'2',"Beta").copy(playSecs=300),
   game("den",'3',"Alpha").copy(playRating=2),game("den",'4',"Mid").copy(playSecs=200),
  )
  // A title's play time is its copies' together.
  assertEquals(listOf("Beta","Mid","Alpha","Zed"),shelf(list,Filters(sort=Sort.PLAY_TIME),all,noJobs).map{it.game.name})
  assertEquals(listOf("Beta","Alpha","Mid","Zed"),shelf(list,Filters(sort=Sort.RATING),all,noJobs).map{it.game.name})
  assertEquals(400L,list.first{it.name=="Beta"}.playSecs)
 }

 @Test fun play_time_groups_playable_games_only_when_enabled(){
  val list=titles(
   game("den",'1',"Playable",installed=true).copy(playSecs=10),
   game("deck",'2',"Offline",installed=true).copy(playSecs=200),
   game("den",'3',"Backlog",installed=false).copy(playSecs=300),
   game("den",'4',"Running",running=true),
  )
  fun shown(group:Boolean)=shelf(list,Filters(sort=Sort.PLAY_TIME,playableFirst=group),{it=="den"},noJobs).map{it.title.name}
  assertEquals(listOf("Running","Playable","Offline","Backlog"),shown(true))
  assertEquals(listOf("Running","Backlog","Offline","Playable"),shown(false))
 }

 @Test fun for_you_pins_the_latest_title_within_its_group_then_orders_by_score_and_name(){
  val (games,_)=parseLibrary("den","""{"games":[{"id":"${"a".repeat(64)}","name":"Alpha","for_you":2.5},{"id":"${"b".repeat(64)}","name":"Beta"}]}""")
  assertEquals(listOf(2.5,0.0),games.map{it.forYou})
  val list=titles(
   game("den",'1',"Zed",installed=true).copy(forYou=2.5,lastPlayed=100),
   game("den",'2',"Alpha",installed=true).copy(forYou=1.0),
   game("deck",'2',"Alpha").copy(forYou=2.5),
   game("den",'3',"Pinned",installed=false).copy(lastPlayed=300,forYou=0.5),
   game("den",'4',"High",installed=false).copy(lastPlayed=200,forYou=9.0),
  )
  fun shown(f:Filters)=shelf(list,f,all,noJobs).map{it.title.name}
  assertEquals(2.5,list.first{it.name=="Alpha"}.forYou,0.0)
  assertEquals(listOf("Alpha","Zed","Pinned","High"),shown(Filters()))
  assertEquals(listOf("Pinned","High","Alpha","Zed"),shown(Filters(playableFirst=false)))
 }

 @Test fun show_hidden_games_adds_the_hidden_ones_to_the_visible_ones(){
  assertFalse(Filters().hiddenShown)
  assertEquals(Filters(show=Show.ALL),Filters().withHidden(true))
  assertTrue(Filters().withHidden(true).hiddenShown)
  assertEquals(Filters(),Filters(show=Show.HIDDEN).withHidden(false))
 }

 @Test fun a_tile_carries_what_its_cover_draws_and_an_unchanged_tile_keeps_its_instance(){
  val list=titles(game("a",'1',"Alpha"),game("b",'2',"Beta",sourceId="B"))
  val job=GameJob("download","steam","B","running","","","",0.5f,1.0,1,category="downloads")
  fun build(jobs:List<GameJob>)=shelf(list,Filters(),{it=="a"},jobs={if(it=="b")jobs else emptyList()},hostName={"Host $it"})
  val first=build(emptyList())
  assertEquals(Shown(list[0],list[0].copies[0],null,false,"Host a"),first[0])
  assertTrue(first[1].offline)
  // The job of one tile changes: the other tile is the same instance, the list is new.
  val next=keepSame(build(listOf(job)),first)
  assertTrue(next[0]===first[0])
  assertEquals(job,next[1].job)
  assertFalse(next===first)
  // Nothing changed: the same list.
  assertTrue(keepSame(build(listOf(job)),next)===next)
 }

 @Test fun a_shelf_snapshot_uses_its_hosts_and_keeps_unchanged_tiles(){
  val a=game("a",'1',"Alpha",installed=true)
  val b=game("b",'2',"Beta",installed=true).copy(lastPlayed=300)
  fun host(id:String)=PairedHost(id,"Host $id","",byteArrayOf())
  val views=listOf(HostView(host("a")),HostView(host("b"),HostStatus.OFFLINE))
  val input=ShelfSnapshot(titles(a,b),views,Filters(host="removed"),"")
  val first=input.build(emptyList())
  assertEquals("",first.filters.host)
  assertEquals(listOf("Alpha","Beta"),first.tiles.map{it.title.name})
  assertEquals("Host b",first.tiles.last().hostName)
  val next=input.copy(views=listOf(views[0],views[1].copy(status=HostStatus.ONLINE))).build(first.tiles)
  assertEquals(listOf("Beta","Alpha"),next.tiles.map{it.title.name})
  assertTrue(first.tiles.first()===next.tiles.last())
 }

 @Test fun a_hosts_jobs_are_read_once_not_for_every_tile_or_comparison(){
  val list=buildTitles(('a'..'z').map{game("a",it,"Game $it")})
  var asked=0
  assertEquals(26,shelf(list,Filters(sort=Sort.ZA),all,jobs={asked++;emptyList()}).size)
  assertEquals(1,asked)
 }

 @Test fun a_title_with_several_copies_drops_its_edition_words_and_names_its_copies(){
  val plain=game("a",'1',"Tomb Raider")
  val goty=game("a",'2',"Tomb Raider: GOTY Edition",key="name:tomb raider",edition="GOTY Edition")
  assertEquals("Tomb Raider",titleName(listOf(plain,goty),goty))
  assertEquals("Tomb Raider: GOTY Edition",titleName(listOf(goty),goty))
  assertEquals("GOTY Edition",variantLabel(goty));assertEquals("Steam",variantLabel(plain))
  assertEquals("Demo",variantLabel(game("a",'3',"X Demo",kind="demo")))
  assertEquals("Test Server",variantLabel(game("a",'4',"H1Z1: Test Server",kind="test")))
 }

 /** An edition is its own tile; a family's tiles follow its first one in every sort, in that sort among themselves. */
 @Test fun editions_are_their_own_titles_and_a_family_stays_together_in_every_sort(){
  fun g(host:String,id:Char,name:String,family:List<String>,installed:Boolean=true,secs:Long=0,source:String="steam")=
   game(host,id,name,source=source,installed=installed).copy(family=family,playSecs=secs)
  val bio=listOf("name:bioshock","igdb:20")
  val list=mergeTitles(listOf(
   HostView(PairedHost("a","Den","1.1.1.1:1",byteArrayOf(1)),HostStatus.ONLINE,listOf(
    g("a",'1',"BioShock",bio,secs=10),g("a",'2',"Celeste",listOf("name:celeste"),secs=50),
    g("a",'3',"BioShock Remastered",bio,secs=90),g("a",'4',"Rapture Remake",listOf("name:rapture","igdb:20"),installed=false))),
   HostView(PairedHost("b","Deck","1.1.1.2:1",byteArrayOf(2)),HostStatus.ONLINE,listOf(g("b",'5',"BioShock",listOf("name:bioshock"),source="gog")))))
  assertEquals(4,list.size)
  assertEquals(2,list.first{it.name=="BioShock"}.copies.size)
  // The title list keeps a family together inside its installed and not installed groups.
  assertEquals(listOf("BioShock","BioShock Remastered","Celeste","Rapture Remake"),list.map{it.name})
  fun shown(f:Filters)=shelf(list.reversed(),f,all,noJobs).map{it.title.name}
  // Playable first (on): the not-installed Rapture Remake stays in its own group.
  assertEquals(listOf("BioShock","BioShock Remastered","Celeste","Rapture Remake"),shown(Filters(sort=Sort.AZ)))
  assertEquals(listOf("Celeste","BioShock Remastered","BioShock","Rapture Remake"),shown(Filters(sort=Sort.ZA)))
  assertEquals(listOf("BioShock Remastered","BioShock","Celeste","Rapture Remake"),shown(Filters(sort=Sort.PLAY_TIME)))
  // Playable first off: the whole family follows its first title.
  assertEquals(listOf("BioShock","BioShock Remastered","Rapture Remake","Celeste"),shown(Filters(sort=Sort.AZ,playableFirst=false)))
  assertEquals(listOf("Rapture Remake","BioShock Remastered","BioShock","Celeste"),shown(Filters(sort=Sort.ZA,playableFirst=false)))
  // A filter takes each title on its own.
  assertEquals(listOf("BioShock Remastered","BioShock","Celeste"),shown(Filters(sort=Sort.PLAY_TIME,status=Status.READY)))
  // A host from before families: its keys already joined editions, so each title is its own family.
  val old=buildTitles(listOf(game("a",'6',"Doom"),game("a",'7',"Doom 3")))
  assertEquals(old.map{it.key},old.map{it.family})
 }

 @Test fun the_library_reply_carries_the_family_and_one_edition_keeps_its_name(){
  val id="a".repeat(64)
  val (games,_)=parseLibrary("h","""{"games":[{"id":"$id","name":"Tomb Raider: GOTY Edition","title_key":"name:tomb raider goty edition","edition":"GOTY Edition","family":["name:tomb raider",7,"igdb:3"]}]}""")
  assertEquals(listOf("name:tomb raider","igdb:3"),games[0].family)
  val goty=games[0];val other=goty.copy(hostId="b")
  assertEquals("Tomb Raider: GOTY Edition",titleName(listOf(goty,other),goty))
 }

 @Test fun the_library_reply_carries_variants_and_the_owners_marks(){
  val id="a".repeat(64);val other="b".repeat(64)
  val (games,_)=parseLibrary("h","""{"games":[
   {"id":"$id","name":"Portal Demo","title_key":"name:portal demo","source":"steam","source_id":"410","variant_kind":"demo","parent_id":"400","identity_key":"igdb:7","edition":"Demo","favorite":true,"hidden":false},
   {"id":"$other","name":"Old","source":"steam"}]}""")
  val demo=games[0]
  assertEquals(listOf("demo","400","igdb:7","Demo"),listOf(demo.variantKind,demo.parentId,demo.identityKey,demo.edition))
  assertTrue(demo.favorite&&!demo.hidden&&demo.marks&&demo.demoOrTest)
  // A host from before marks sends neither.
  assertFalse(games[1].marks||games[1].favorite)
 }

 @Test fun a_job_offers_pause_resume_retry_and_cancel_as_on_the_desktop(){
  val job=parseJobs("""{"jobs":[{"id":"job-7","kind":"download","category":"downloads","store":"steam","game_id":"B","phase":{"state":"running"},"progress":{},"updated":1,"order":1}]}""")[0]
  assertEquals("job-7",job.id)
  assertEquals(JobActions("Pause",true),coverJobActions(job))
  assertEquals(JobActions("Resume",true),coverJobActions(job.copy(state="paused_by_user")))
  assertEquals(JobActions("Retry",false),coverJobActions(job.copy(state="failed")))
  assertEquals(JobActions(null,true),coverJobActions(job.copy(state="paused_while_playing")))
  assertEquals(JobActions(null,false),coverJobActions(job.copy(state="completed")))
  // An extension job (any category) retries once stopped, through the paired resume route; only its cancel keeps its own route.
  val ext=job.copy(kind="extension",category="game")
  assertEquals(JobActions(null,true),coverJobActions(ext))
  assertEquals(JobActions("Retry",false),coverJobActions(ext.copy(state="failed")))
  assertEquals(JobActions("Retry",false),coverJobActions(ext.copy(state="cancelled")))
  assertEquals("/mygs/v1/jobs/resume",jobActionRequest(ext.copy(state="failed"),"resume")?.first)
  assertEquals("/mygs/v1/jobs/job-7/cancel",jobActionRequest(ext,"cancel")?.first)
 }

 @Test fun a_cancel_keeps_the_files_except_an_extensions_install(){
  fun body(kind:String,action:String="cancel")=jobActionRequest(parseJobs(
   """{"jobs":[{"id":"j","kind":"$kind","category":"downloads","store":"steam","phase":{"state":"running"}}]}""")[0],action)!!.second
  for(kind in listOf("download","update","import","extension"))assertTrue(kind,body(kind).getBoolean("keepData"))
  assertFalse(body("extension-install").getBoolean("keepData"))
  // Nothing else says it: the host refuses the word on a pause or a resume.
  assertFalse(body("download","pause").has("keepData"))
 }

 @Test fun the_answer_that_keeps_the_work_never_says_cancel(){
  fun words(kind:String)=cancelWords(parseJobs("""{"jobs":[{"id":"j","kind":"$kind","store":"steam","phase":{"state":"running"}}]}""")[0])
  // Every kind the host sends (JobKind); an extension's own job and a later kind get the plain words.
  val kinds=listOf("download","update","tool_install","cloud_upload","import","move","verify","repair","uninstall","extension-install")
  for(kind in kinds+listOf("extension","later")){
   val w=words(kind)
   assertFalse(kind,w.keep.contains("cancel",true));assertTrue(kind,w.cancel.startsWith("Cancel"))
   assertEquals(kind,kind !in kinds,w.cancel=="Cancel")
  }
  assertEquals(CancelWords("Keep downloading","Cancel download"),words("download"))
 }

 @Test fun a_job_offers_only_what_its_host_lets_this_device_do(){
  fun job(may:String,state:String="running",kind:String="extension-install")=parseJobs(
   """{"jobs":[{"id":"j","kind":"$kind","category":"downloads","store":"steam","game_id":"B","phase":{"state":"$state"},"updated":1,"order":1$may}]}""")[0]
  val none=""","may":{"resume":false,"pause":false}"""
  assertEquals(JobActions(null,true),coverJobActions(job(none)))
  assertEquals(JobActions(null,true),coverJobActions(job(none,"paused_by_user")))
  for(state in listOf("failed","cancelled"))assertEquals(JobActions(null,false),coverJobActions(job(none,state)))
  assertEquals(listOf("cancel"),jobActions(job(none,kind="verify")))
  assertNull(jobActionRequest(job(none,"failed"),"resume"));assertNull(jobActionRequest(job(none),"pause"))
  // Each answer is its own; the phase still decides what a yes shows.
  val pauseOnly=""","may":{"resume":false,"pause":true}"""
  assertEquals("Pause",coverJobActions(job(pauseOnly)).toggle);assertEquals(null,coverJobActions(job(pauseOnly,"failed")).toggle)
  val resumeOnly=""","may":{"resume":true,"pause":false}"""
  assertEquals(null,coverJobActions(job(resumeOnly)).toggle);assertEquals("Resume",coverJobActions(job(resumeOnly,"paused_by_user")).toggle)
  assertEquals(null,coverJobActions(job(""","may":{"resume":true,"pause":true}""","completed")).toggle)
  // An older host says nothing: as before.
  assertEquals(null,job("").may);assertEquals("Retry",coverJobActions(job("","failed")).toggle)
  // A stopped job this device may not retry does not hold Download back; one it may retry does.
  assertTrue(canAskDownload(false,job(none,"failed")));assertFalse(canAskDownload(false,job(none)))
  assertFalse(canAskDownload(false,job("","failed")))
  // But a failed import may have left a half-made copy; a cancelled one was a clear no to it.
  assertTrue(importLeft(job(none,"failed","import")));assertFalse(canAskDownload(false,job(none,"failed","import")))
  assertFalse(importLeft(job(none,"cancelled","import")));assertTrue(canAskDownload(false,job(none,"cancelled","import")))
  assertFalse(importLeft(job("","failed","import")));assertFalse(importLeft(job(none,"running","import")));assertFalse(importLeft(null))
 }
 @Test fun filters_drop_a_removed_host_and_a_gone_source_and_name_the_empty_shelf(){
  val t=titles(game("h1",'a',"Hades"))
  val f=Filters(host="gone",source="epic",favorites=true)
  assertEquals(Filters(favorites=true),f.inEffect(t){it=="h1"})
  assertEquals(Filters(host="h1",source="steam"),Filters(host="h1",source="steam").inEffect(t){it=="h1"})
  assertEquals("No games to show",Filters().emptyLine())
  assertEquals("No favorites yet",Filters(favorites=true).emptyLine())
  assertEquals("No hidden games",Filters(show=Show.HIDDEN).emptyLine())
  assertEquals("No matching games",Filters(source="steam").emptyLine())
 }

 @Test fun wake_result_clears_when_the_host_status_changes_but_not_mid_wake(){
  assertTrue(keepsWakeStatus(HostStatus.ONLINE,HostStatus.ONLINE,"Online"))
  assertFalse(keepsWakeStatus(HostStatus.ONLINE,HostStatus.OFFLINE,"Online"))
  assertTrue(keepsWakeStatus(HostStatus.OFFLINE,HostStatus.ONLINE,WAKING))
 }
 @Test fun a_description_with_nothing_to_clean_reads_as_the_cleaned_one(){
  // A trailing tag sends the same text the long way.
  for(s in listOf(""," a b ","One line. Two: 100% (yes) \u00a0 x","\r trailing\r","a > b"))assertEquals(s,plain("$s<i></i>"),plain(s))
  assertEquals("a\nb & c",plain("a<br/>\n\nb  &amp;\tc"))
 }
}
