package app.mygs.core.library

import org.json.JSONArray
import org.json.JSONObject

/** What a host's library entry says about a game beyond Play: the game page's About rows. */
data class GameFacts(
 val description:String="",val version:String="",val size:Long=0,val edition:String="",
 val year:String="",val genres:List<String> = emptyList(),val reason:String="",
)

fun parseFacts(g:JSONObject):GameFacts {
 val info=g.optJSONObject("info")
 fun text(o:JSONObject?,k:String)=o?.opt(k)?.takeIf{it!=JSONObject.NULL}?.toString()?.trim().orEmpty()
 fun list(a:JSONArray?)=(0 until minOf(a?.length()?:0,8)).mapNotNull{a!!.optString(it).trim().takeIf{s->s.isNotEmpty()}}
 return GameFacts(
  description=plain(text(info,"summary").ifEmpty{text(g,"description")}).take(1200),
  version=text(g,"version").take(40),
  size=g.optLong("size").coerceAtLeast(0),
  edition=text(g,"edition").take(40),
  year=text(info,"year"),
  genres=list(info?.optJSONArray("genres")),
  // Only a reason in words, for an installed game: a code such as "not-installed" is not shown.
  reason=when{
   // Still launches, after the host asks for the launcher.
   g.optBoolean("installed")&&text(g,"readiness_reason")==LAUNCHER_REQUIRED->"Launcher needed"
   g.optBoolean("launch_ready")||!g.optBoolean("installed")->""
   else->text(g,"readiness_reason").take(80).takeIf{' ' in it}.orEmpty()
  },
 )
}

/** Store descriptions may carry simple HTML: tags out, common entities decoded, spaces folded. Most have nothing of that and are only trimmed. */
fun plain(s:String)=if(s.none{it=='<'||it=='&'||it=='\t'||it=='\n'}&&"  " !in s)s.trim() else s.replace(BREAKS,"\n").replace(TAGS,"")
 .replace("&amp;","&").replace("&quot;","\"").replace("&#39;","'").replace("&lt;","<").replace("&gt;",">").replace("&nbsp;"," ")
 .replace(SPACES," ").replace(BLANK_LINES,"\n").trim()
// Compiled once: [plain] runs per game in every library reply.
private val BREAKS=Regex("<br\\s*/?>|</p>",RegexOption.IGNORE_CASE)
private val TAGS=Regex("<[^>]*>")
private val SPACES=Regex("[ \\t]+")
private val BLANK_LINES=Regex("\\n\\s*\\n+")

/** Sizes in GB or MB, 1024 based like the desktop (`bytes.ts`). */
fun sizeText(bytes:Long):String = when {
 bytes<=0->""
 bytes>=1L shl 30->String.format(java.util.Locale.ROOT,"%.1f GB",bytes/1073741824.0)
 else->"${maxOf(1,bytes shr 20)} MB"
}

private fun isHumanVersion(version:String):Boolean =
 version.length<=16&&('.' in version||(version.length>=2&&version[0]=='v'&&version[1] in '0'..'9'))

/** The facts as one line under the title: edition, version, year, genres, size. */
fun factsLine(f:GameFacts):String=listOf(f.edition,f.version.takeIf(::isHumanVersion)?.let{"Version $it"}.orEmpty(),f.year,
 f.genres.take(3).joinToString(", "),sizeText(f.size)).filter{it.isNotEmpty()}.joinToString("  ·  ")

// The desktop's names (storeIdentity.ts) for the built-in stores and the extension stores and emulators it knows.
private val SOURCE_NAMES=mapOf("steam" to "Steam","epic" to "Epic Games","local" to "Local game","emulator" to "Emulator",
 "gog" to "GOG","amazon" to "Amazon Games","ubisoft" to "Ubisoft Connect","ea" to "EA app","rockstar" to "Rockstar Games Launcher",
 "kytyps5" to "KytyPS5","kytyps5" to "KytyPS5","astroport" to "AstroPort")
/** Another extension's source id (ps5, ppsspp) reads best in capitals. */
fun sourceName(source:String)=SOURCE_NAMES[source]?:SOURCE_NAMES[storeKey(source)]?:source.uppercase().take(16)
