package app.mygs.core.library

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * The Library's Filter & sort choices, as on the desktop: Show, Status, Source, Host, Demos and test versions and
 * Sort by. Favorites, a shelf of its own on the desktop, is a switch here. Hidden and favorite
 * marks come from the hosts.
 */
enum class Show{ VISIBLE, HIDDEN, ALL }
/** Where a game stands, as its tile shows it. */
enum class Status{ ALL, READY, DOWNLOADING }
/** Rating is available on the phone. The Launcher lists [TV_SORTS]. */
enum class Sort(val label:String){ FOR_YOU("For you"), AZ("Title A–Z"), ZA("Title Z–A"), RECENT("Last played"), PLAY_TIME("Play time"), RATING("Rating") }
val TV_SORTS=listOf(Sort.FOR_YOU,Sort.AZ,Sort.ZA,Sort.RECENT,Sort.PLAY_TIME)

/** [source] and [host] are empty for all of them. */
data class Filters(
 val show:Show=Show.VISIBLE,val favorites:Boolean=false,val status:Status=Status.ALL,
 val source:String="",val host:String="",val extras:Boolean=false,val sort:Sort=Sort.FOR_YOU,
 /** Only titles with no play record on any copy (MyGS Launcher's Never played tag). */
 val neverPlayed:Boolean=false,
 val playableFirst:Boolean=true,
){
 /** The phone's Show hidden games switch: on shows hidden games with the visible ones. */
 val hiddenShown get()=show!=Show.VISIBLE
 fun withHidden(on:Boolean)=copy(show=if(on)Show.ALL else Show.VISIBLE)
}

/** Kept while the app runs, like the desktop's; a restart shows every visible game again. */
var libraryFilters by mutableStateOf(Filters())

/**
 * A copy's place on the shelf: 0 playable now, 1 on its host but not set up yet, 2 downloading
 * (queued, paused or failed too), 3 on an offline host, set up or not, 4 not installed.
 */
fun shelfRank(game:Game,online:Boolean,job:GameJob?):Int = when {
 game.installed->if(online)0 else 3
 // Its first setup can run as a job of its own: it stays with those that need one.
 game.needsSetup->if(online)1 else 3
 job?.isDownloadTransfer()==true->2
 else->4
}
private fun statusMatches(status:Status,rank:Int)=when(status){Status.READY->rank==0;Status.DOWNLOADING->rank==2;Status.ALL->true}

/**
 * A tile: the title and the copy it shows, with what its cover draws from the hosts: the copy's
 * job, whether its host is known offline and the host's name. Worked out once per shelf, so a
 * cover does not read the hosts and only a tile whose values changed is drawn again. [needsSetup]: no copy plays, and this one
 * waits for its setup.
 */
data class Shown(val title:Title,val game:Game,val job:GameJob?=null,val offline:Boolean=false,val hostName:String="",val needsSetup:Boolean=false)

/**
 * The shelf, one tile per title. Hidden and Favorites go by the title (any copy); Source, Host,
 * Status and the demo rule by copy: a title stays when any copy passes, and its tile shows the
 * passing copy that plays first. Demos and test builds show only with [Filters.extras], unless
 * they are a copy of a full game's title. Running copies lead, then [shelfRank] when Playable
 * first is on. Play statistics come from all copies of a title. For you pins the latest played
 * title within its group, then sorts by score and name. A family's titles then follow its first
 * one inside its running and Playable first group. [pickOnline] can require confirmed reachability for the choice while the tile still treats hosts being checked as available.
 */
fun shelf(titles:List<Title>,f:Filters,online:(String)->Boolean,jobs:(String)->List<GameJob>,hostName:(String)->String? ={null},
 playFirst:List<String> = emptyList(),pickOnline:(String)->Boolean=online):List<Shown> {
 val index=HashMap<String,JobIndex>()
 fun jobOf(g:Game)=index.getOrPut(g.hostId){JobIndex(jobs(g.hostId))}.of(g)
 val shown=titles.mapNotNull{t->
  if(f.show!=Show.ALL&&t.hidden!=(f.show==Show.HIDDEN))return@mapNotNull null
  if(f.favorites&&!t.favorite)return@mapNotNull null
  if(f.neverPlayed&&(t.lastPlayed>0L||t.playSecs>0L))return@mapNotNull null
  val passing=t.copies.filter{c->
   (f.extras||!c.demoOrTest)&&(f.source.isEmpty()||c.source==f.source)&&(f.host.isEmpty()||c.hostId==f.host)&&
    (f.status==Status.ALL||statusMatches(f.status,shelfRank(c,online(c.hostId),jobOf(c))))
  }
  if(passing.isEmpty())null else playsFirst(passing,playFirst,pickOnline).let{g->
   // The owner may have picked the copy to set up while another plays: the title stays playable.
   val setup=shelfRank(g,online(g.hostId),null)==1&&passing.none{shelfRank(it,online(it.hostId),null)==0}
   Shown(t,g,jobOf(g),!online(g.hostId),hostName(g.hostId).orEmpty(),setup)
  }
 }
 // Work out each title's sort values once.
 class Row(val s:Shown,val rank:Int,val name:String,val played:Long,val secs:Long,val rating:Int,val score:Double)
 val rows=shown.map{Row(it,shelfRank(it.game,!it.offline,it.job).let{r->if(r==1&&!it.needsSetup)0 else r},it.title.name.lowercase(),it.title.lastPlayed,it.title.playSecs,it.title.playRating,it.title.forYou)}
 val name=compareBy<Row>{it.name}
 val lastPlayed=compareByDescending<Row>{it.played}.then(name)
 val order=when(f.sort){
  Sort.AZ->name
  Sort.ZA->name.reversed()
  Sort.RECENT->lastPlayed
  Sort.PLAY_TIME->compareByDescending<Row>{it.secs}.then(name)
  Sort.RATING->compareByDescending<Row>{it.rating}.then(name)
  Sort.FOR_YOU->{
   val pinned=rows.minWithOrNull(lastPlayed)?.takeIf{it.played>0}
   compareBy<Row>{it!==pinned}.thenByDescending{it.score}.then(name)
  }
 }
 val groups=compareBy<Row>({!it.s.game.isPlaying},{if(f.playableFirst)it.rank else 0})
 return rows.sortedWith(groups.then(order)).familiesTogether({it.s.title.family},{it.s.game.isPlaying to (if(f.playableFirst)it.rank else 0)}).map{it.s}
}

/** [next] with each tile equal to one in [previous] as that instance, and [previous] itself when nothing changed: a cover whose tile did not change is skipped. */
fun keepSame(next:List<Shown>,previous:List<Shown>):List<Shown> {
 val old=previous.associateBy{it.title.key}
 val kept=next.map{s->old[s.title.key]?.takeIf{it==s}?:s}
 return if(kept==previous)previous else kept
}

/** A shelf build reads only the titles, hosts, filters and query captured together on Main. */
data class ShelfSnapshot(val titles:List<Title>,val views:List<HostView>,val filters:Filters,val query:String,val playFirst:List<String> = emptyList()){
 fun build(previous:List<Shown>):ShelfResult {
  android.os.Trace.beginSection("MygsLibrary.shelf")
  try{
   val hosts=views.associateBy{it.host.id}
   val effective=filters.inEffect(titles,hosts::containsKey)
   val next=shelf(search(titles,query),effective,{hosts[it]?.status!=HostStatus.OFFLINE},
    {hosts[it]?.jobs.orEmpty()},{hosts[it]?.host?.name},playFirst,{hosts[it]?.status==HostStatus.ONLINE})
   return ShelfResult(this,effective,keepSame(next,previous))
  }finally{android.os.Trace.endSection()}
 }
}

data class ShelfResult(val input:ShelfSnapshot,val filters:Filters,val tiles:List<Shown>)

/** The shelf [build] makes, worked out again only when [keys] change, keeping the tiles that did not change ([keepSame]). */
@androidx.compose.runtime.Composable
fun rememberShelf(vararg keys:Any?,build:()->List<Shown>):List<Shown> {
 val last=androidx.compose.runtime.remember{arrayOf(emptyList<Shown>())}
 return androidx.compose.runtime.remember(*keys){
  android.os.Trace.beginSection("MygsLibrary.shelf")
  try{keepSame(build(),last[0]).also{last[0]=it}}finally{android.os.Trace.endSection()}
 }
}

/** The stores and sources the hosts' games come from, in the order first seen. */
fun sourcesOf(titles:List<Title>):List<String> = titles.flatMap{t->t.copies.map{it.source}}.distinct()

/**
 * The filters as they narrow the shelf now: a host that was removed no longer narrows it, nor a
 * source no game comes from any more (the panel would show All while it still narrowed).
 */
fun Filters.inEffect(titles:List<Title>,hostKnown:(String)->Boolean):Filters =
 let{f->if(f.host.isNotEmpty()&&!hostKnown(f.host))f.copy(host="") else f}
  .let{f->if(f.source.isNotEmpty()&&f.source !in sourcesOf(titles))f.copy(source="") else f}

/** The one line over an empty shelf. */
fun Filters.emptyLine():String {
 val only=copy(show=Show.VISIBLE,favorites=false)==Filters()
 return when {
  this==Filters()->"No games to show"
  only&&show==Show.HIDDEN&&!favorites->"No hidden games"
  only&&favorites&&show==Show.VISIBLE->"No favorites yet"
  else->"No matching games"
 }
}
