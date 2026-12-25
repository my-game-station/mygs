package app.mygs.core.library

/**
 * Titles as the desktop builds them: the games of every host
 * grouped into one entry per game, the copy a title plays first, and the names its copies go by.
 */

/** Stable across title rebuilds and distinct for the same game on different hosts. */
val Game.copyKey get()="$hostId:$id"

/** A demo or a test build (the host's `variant_kind`), not a game the owner bought. */
val Game.demoOrTest get()=variantKind=="demo"||variantKind=="test"

/**
 * A game's link keys: its id, the host's title key and its matched identity. A demo or test
 * build has only its id, so neither joins another game by name. A host from before title keys
 * links by the name itself.
 */
private fun linkKeys(g:Game):List<String> = if(g.demoOrTest)listOf("id:${g.id}")
 else listOfNotNull("id:${g.id}",g.titleKey.ifEmpty{"name:${g.name.lowercase()}"},g.identityKey.takeIf{it.isNotEmpty()})

/**
 * Groups games that share any link key, and each demo with its full game: a game of the same
 * store, on any host, whose id is the demo's `parent_id`. Groups keep the order of their first game.
 */
fun groupTitles(games:List<Game>):List<List<Game>> {
 val parent=IntArray(games.size){it}
 fun find(i:Int):Int{var root=i;while(parent[root]!=root)root=parent[root];var at=i;while(parent[at]!=root){val next=parent[at];parent[at]=root;at=next};return root}
 // The smaller index stays the root, so a group's root is its first game.
 fun join(a:Int,b:Int){val x=find(a);val y=find(b);if(x!=y)parent[maxOf(x,y)]=minOf(x,y)}
 val owner=HashMap<String,Int>();val full=HashMap<String,Int>()
 games.forEachIndexed{i,g->
  if(g.sourceId.isNotEmpty()&&!g.demoOrTest)full.putIfAbsent("${g.source}:${g.sourceId}",i)
  for(key in linkKeys(g))owner.putIfAbsent(key,i)?.let{join(it,i)}
 }
 games.forEachIndexed{i,g->if(g.variantKind=="demo"&&g.parentId.isNotEmpty())full["${g.source}:${g.parentId}"]?.let{join(it,i)}}
 return games.indices.groupBy(::find).values.map{group->group.map(games::get)}
}

/** A game's family keys: the host's, or for a host from before them its title keys, which then joined editions. */
private fun familyKeys(g:Game):List<String> = g.family.ifEmpty{listOfNotNull(g.titleKey.ifEmpty{"name:${g.name.lowercase()}"},g.identityKey.takeIf{it.isNotEmpty()})}

/**
 * The list in its sorted order, each family's later members in the same [group] (the
 * running and Playable first group the sort already orders) moved up to follow its first one
 * there, in the same order among themselves.
 */
fun <T> List<T>.familiesTogether(family:(T)->String,group:(T)->Any = {Unit}):List<T> = groupBy{family(it) to group(it)}.values.flatten()

/**
 * One title per group. Its key is its smallest copy key, so it stays when the copy shown
 * changes; a title in [previous] keeps the key it had while that copy is still one of its own,
 * so a host that answers later does not move the open game page or the focused tile. A title
 * equal to its previous one is that same instance, so its tile is not drawn again.
 */
fun buildTitles(games:List<Game>,previous:List<Title> = emptyList()):List<Title> {
 val had=previous.associateBy{it.key}
 val groups=groupTitles(games)
 val keys=groups.map{copies->copies.map{it.copyKey}.let{k->k.filter{it in had}.minOrNull()?:k.min()}}
 // Titles whose games share a family key are one family, named by its first title.
 val parent=IntArray(groups.size){it}
 fun find(i:Int):Int{var at=i;while(parent[at]!=at){parent[at]=parent[parent[at]];at=parent[at]};return at}
 val owner=HashMap<String,Int>()
 groups.forEachIndexed{i,copies->for(key in copies.flatMap(::familyKeys))owner.putIfAbsent(key,i)?.let{j->val x=find(i);val y=find(j);if(x!=y)parent[maxOf(x,y)]=minOf(x,y)}}
 return groups.mapIndexed{i,copies->
  val t=Title(keys[i],titleName(copies,copies.firstOrNull{!it.demoOrTest}?:copies.first()),copies,keys[find(i)])
  had[t.key]?.takeIf{it==t}?:t
 }
}

/**
 * The title a game page opened with [key] shows now. A key still moves when its copy leaves
 * (its host is removed, two titles become one): the page then follows the game the key names,
 * or one of the copies it showed before ([seen], their ids: a copy from another store has its
 * own), under the key it opened with, so its own state and focus stay.
 */
fun titleFor(titles:List<Title>,key:String,seen:Set<String> = emptySet()):Title? = titles.firstOrNull{it.key==key}
 ?:key.substringAfterLast(':').let{id->titles.firstOrNull{t->t.copies.any{it.id==id||it.id in seen}}}?.copy(key=key)

/** The copies a mark is sent to: a host from before marks, or one known to be offline, is not asked. */
fun markAsked(copies:List<Game>,online:(String)->Boolean):List<Game> = copies.filter{it.marks&&online(it.hostId)}

/**
 * The hosts that keep a mark from holding on a title, [saved] being the copies whose host took
 * it: setting it holds when one copy took it, clearing it only when no copy still has it
 * ([had], before the change).
 */
fun markBlockers(copies:List<Game>,saved:List<Game>,on:Boolean,had:(Game)->Boolean):List<String> {
 val left=copies.filter{it !in saved}
 return (if(on)left.takeIf{saved.isEmpty()}.orEmpty() else left.filter(had)).map{it.hostId}.distinct()
}

/**
 * A streamed copy, then a copy playing on its host, then the remembered, ready, installed, one that needs its setup, or an available copy.
 * After checking for a running copy, use online hosts when possible. In the default order,
 * a demo or test build gives way to a full copy that is installed or can be installed.
 */
fun playsFirst(copies:List<Game>,playFirst:List<String> = emptyList(),online:(String)->Boolean):Game {
 if(copies.size==1)return copies[0]
 copies.firstOrNull{it.running}?.let{return it}
 copies.firstOrNull{it.playedOnHost}?.let{return it}
 val reachable=copies.filter{online(it.hostId)}.ifEmpty{copies}
 if(reachable.size==1)return reachable[0]
 if(playFirst.isNotEmpty()){
  val byKey=reachable.associateBy{it.copyKey}
  playFirst.firstNotNullOfOrNull(byKey::get)?.let{return it}
 }
 val full=reachable.filter{!it.demoOrTest}
 val pool=if(full.size<reachable.size&&full.any{it.installed||it.needsSetup||it.sourceId.isNotEmpty()})full else reachable
 return pool.firstOrNull{it.ready}?:pool.firstOrNull{it.installed}?:pool.firstOrNull{it.needsSetup}?:pool.first()
}

/** A title's copies in plays-first order, for the Variants list. */
fun variantOrder(copies:List<Game>,playFirst:List<String> = emptyList(),online:(String)->Boolean):List<Game> {
 val rest=copies.toMutableList();val ordered=ArrayList<Game>(copies.size)
 while(rest.isNotEmpty()){val next=playsFirst(rest,playFirst,online);ordered+=next;rest.remove(next)}
 return ordered
}

/** The new pick leads, replacing any earlier pick for this title and preserving other titles' choices. */
internal fun choosePlaysFirst(saved:List<String>,title:Title,game:Game):List<String> {
 val keys=title.copies.map{it.copyKey}.toSet()
 val key=game.copyKey
 if(key !in keys)return saved
 val others=saved.filterNot{it in keys}
 return if(keys.size>1)listOf(key)+others else others
}

/**
 * The name a title is drawn and sorted by: the shown copy's name without its edition words, for
 * a title whose copies name different editions. A title of one edition, or an edition that is
 * not at the end of the name, keeps the whole name, so an edition's tile never reads as the original's.
 */
fun titleName(copies:List<Game>,shown:Game):String {
 val name=shown.name;val edition=shown.edition
 if(copies.all{it.edition==edition}||edition.isEmpty()||!name.endsWith(edition))return name
 return name.dropLast(edition.length).trimEnd(' ','\t',':','-').ifEmpty{name}
}

private val NAME_TAIL=Regex("(?:^|[\\s:–-])(demo|test server|public test|playtest|beta)\\s*$",RegexOption.IGNORE_CASE)
/** A copy's name in the Variants list: "Demo" for a demo, else its edition and its name's demo or test tail, else its store. */
fun variantLabel(g:Game):String {
 if(g.variantKind=="demo")return "Demo"
 val tail=NAME_TAIL.find(g.name)?.groupValues?.get(1).orEmpty()
 return listOf(g.edition,tail).filter{it.isNotEmpty()}.joinToString(" ").ifEmpty{sourceName(g.source)}
}
