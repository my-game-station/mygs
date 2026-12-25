package app.mygs.core.panel

import app.mygs.core.library.*

/** Editable values this device has set for this game, in page order; `no_reset` marks one whose reset only the host's owner may do. */
fun resetItems(sections: List<PageSection>): List<Pair<String, String>> =
    sections.flatMap { section ->
        section.items.filter {
            it.canEditPageValue() && it.scope == "game_on_device" && it.from == "game_on_device" && !it.raw.optBoolean("no_reset")
        }.map { section.id to it.id }
    }

/** LB/RB and LT/RT: the tab before or after [current], round past the ends as on the desktop. */
fun <T> stepTab(tabs:List<T>,current:T,delta:Int):T {
 val n=tabs.size;return tabs[((tabs.indexOf(current).coerceAtLeast(0)+delta)%n+n)%n]
}

/** The About tab's sections (gamePanel.ts `aboutFacts`); a row without a value, and a section without rows, is left out. */
fun aboutSections(source:String,f:GameFacts,host:String,installed:Boolean):List<Pair<String,List<Pair<String,String>>>> = listOf(
 "Game" to listOf("Store" to sourceName(source),"Edition" to f.edition,"Version" to f.version,"Released" to f.year,"Genres" to f.genres.joinToString(", ")),
 "Installation" to listOf("Status" to if(installed)"Installed" else "Not installed","Size" to sizeText(f.size),"Host" to host,"Setup needed" to f.reason),
).map{(name,rows)->name to rows.filter{it.second.isNotEmpty()}}.filter{it.second.isNotEmpty()}
