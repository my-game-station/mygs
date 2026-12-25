package app.mygs.core.stream

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import app.mygs.core.settings.ClientSettings

/**
 * The saved values only a start of the game takes up, by the key of the overlay row that edits them
 * ([app.mygs.core.panel.PlayRow.restartKey]). Audio codec counts only as Dolby or not: Opus and PCM change at a reattach.
 */
fun restartValues(s:ClientSettings):Map<String,Any?> =linkedMapOf(
 "picture:resolution" to (s.exactResolution?:s.resolution),
 "picture:fps" to s.fps,
 "picture:hdr" to s.hdr,
 "streaming:chroma" to s.chroma,
 "streaming:codec" to s.codec,
 "streaming:audio" to (s.audioCodec=="dolby"),
 "streaming:audio_channels" to s.audioChannels,
)

/**
 * What a restart of the running game would change: the restart-class values that differ from the ones it
 * [started] with. Pure: the caller passes the values saved now and the keys that are restart-class now (the TV
 * classes some by the host's page).
 */
class PendingRestart(started:Map<String,Any?>){
 /** Whether a saved value (first) asks a start for what the game runs with (second); the overlay passes its own. */
 fun interface Same{fun same(key:String,saved:Any?,started:Any?):Boolean}
 /** The values the running game uses: those of its start, and each change it took up while running. */
 var started by mutableStateOf(started);private set
 /** What was pending when the owner last chose Later; null before. */
 private var later:Map<String,Any?>?=null

 /** The keys of [restart] whose [saved] value is not the one the game runs with, in [restart]'s order. */
 fun rows(saved:Map<String,Any?>,restart:Collection<String>,same:Same=EQUAL):List<String> =
  restart.distinct().filter{it in saved&&it in started&&!same.same(it,saved[it],started[it])}
 private fun pending(saved:Map<String,Any?>,restart:Collection<String>,same:Same)=rows(saved,restart,same).associateWith{saved[it]}
 /**
  * The rows the close prompt names; empty shows no prompt: nothing is pending, or every pending value is one Later
  * already kept. A row not drawn now (the TV's page not loaded yet) neither asks nor forgets its Later.
  */
 fun prompt(saved:Map<String,Any?>,restart:Collection<String>,same:Same=EQUAL):List<String> =
  pending(saved,restart,same).takeIf{p->p.any{(k,v)->later?.let{k in it&&it[k]==v}!=true}}?.keys?.toList().orEmpty()
 /** Later: play goes on with the old values, and the prompt stays away until another restart-class value changes. */
 fun later(saved:Map<String,Any?>,restart:Collection<String>,same:Same=EQUAL){later=later.orEmpty()-restart.toSet()+pending(saved,restart,same)}
 /** The running game took [keys] up without a restart (a live change): their [saved] values are the ones it runs with. */
 fun applied(keys:Collection<String>,saved:Map<String,Any?>){started=started+keys.filter{it in saved}.associateWith{saved[it]}}
 private companion object{val EQUAL=Same{_,a,b->a==b}}
}
