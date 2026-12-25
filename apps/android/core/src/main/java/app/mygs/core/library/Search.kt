package app.mygs.core.library

import java.text.Normalizer

private val MARKS=Regex("\\p{Mn}+")
/** Lower case, accents dropped: "Pokémon" and "POKEMON" read the same. */
private fun folded(s:String)=MARKS.replace(Normalizer.normalize(s,Normalizer.Form.NFD),"").lowercase()

/** The Library's search on the phone and the TV: the titles whose name ([titleName]) holds [q], ignoring case and accents; all of them for a blank [q]. */
fun search(titles:List<Title>,q:String):List<Title> {
 val want=folded(q.trim())
 return if(want.isEmpty())titles else titles.filter{want in folded(it.name)}
}
