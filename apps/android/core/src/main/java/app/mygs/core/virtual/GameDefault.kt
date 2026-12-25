package app.mygs.core.virtual

import app.mygs.core.library.Title

/**
 * Where a title's default virtual controller is saved: its store identity `source:sourceId`
 * (the smallest among its copies), which is the same on every host and every run; else the
 * title key. A title key alone moves between runs: it is the copy known first.
 */
fun gameDefaultKey(title:Title):String = storeKeys(title).firstOrNull()?:title.key

/** The keys a saved choice is looked for under, in order: the store identities, each copy's `hostId:id`, the title key (older saves). */
fun gameDefaultLookups(title:Title):List<String> = (storeKeys(title)+title.copies.map{"${it.hostId}:${it.id}"}+title.key).distinct()

private fun storeKeys(title:Title)=title.copies.filter{it.sourceId.isNotEmpty()}.map{"${it.source}:${it.sourceId}"}.distinct().sorted()

fun gameDefaultFor(store:VirtualControllers,title:Title):String? = gameDefaultLookups(title).firstNotNullOfOrNull{store.defaultFor(it)}

fun setGameDefault(store:VirtualControllers,title:Title,id:String):Boolean = store.setDefault(gameDefaultKey(title),id)

/** The names of the games each controller is the default for, as [gameDefaultFor] decides it, reading the store once. */
fun gamesByController(store:VirtualControllers,titles:List<Title>):Map<String,List<String>> {
 val choices=store.gameChoices();val ids=store.all().map{it.id}.toSet()
 return titles.mapNotNull{t->gameDefaultLookups(t).firstNotNullOfOrNull{k->choices[k]?.takeIf{it in ids}}?.let{it to t.name}}
  .groupBy({it.first},{it.second})
}
