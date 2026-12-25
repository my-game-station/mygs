package app.mygs.core.launch

import app.mygs.core.library.Game
import app.mygs.core.library.HostStatus
import app.mygs.core.library.HostView
import app.mygs.core.library.LibraryModel
import app.mygs.core.library.Title
import kotlinx.coroutines.flow.first
import java.net.URLDecoder
import java.net.URLEncoder

/**
 * The stable link to one game on one host (FEATURES.md "Direct-launch links"):
 * `mygs://play?host=<host id>&source=<source>&game=<game id>`, each value percent-encoded. The host id is the
 * paired host's certificate fingerprint and the game id the host's library id, sha256 of `<source>:<store id>`,
 * so both survive a library rebuild. A link only opens the normal Play of a paired host: pairing and the host's
 * admission still decide.
 */
data class LaunchLink(val host:String,val source:String,val game:String){
 fun uri()="mygs://play?host=${enc(host)}&source=${enc(source)}&game=${enc(game)}"
 /** One id per game for shortcuts and TV home rows. */
 val key get()="$host:$game"

 companion object {
  fun of(g:Game)=LaunchLink(g.hostId,g.source,g.id)

  /** Null for anything that is not a well-formed play link. */
  fun parse(text:String?):LaunchLink? {
   if(text==null||text.length>2048)return null
   val rest=listOf("mygs://play?","mygs://play/?").firstOrNull{text.startsWith(it,ignoreCase=true)}?.let{text.substring(it.length)}?:return null
   val params=runCatching{
    rest.substringBefore('#').split('&').filter{it.isNotEmpty()}.associate{p->dec(p.substringBefore('='))to dec(p.substringAfter('=',""))}
   }.getOrNull()?:return null
   val host=params["host"]?.takeIf{it.isNotEmpty()&&it.length<=256}?:return null
   val game=params["game"]?.takeIf{g->g.length==64&&g.all{it in '0'..'9'||it in 'a'..'f'}}?:return null
   return LaunchLink(host,params["source"].orEmpty().take(64),game)
  }
  private fun enc(s:String)=URLEncoder.encode(s,"UTF-8").replace("+","%20")
  private fun dec(s:String)=URLDecoder.decode(s,"UTF-8")
 }
}

/**
 * This install's random key, which the app puts on the link intents it writes itself (phone shortcuts, the TV's home
 * channel and Watch Next) as [EXTRA]. The activities are exported for the launcher, so another app could send them a
 * link; without the key it opens nothing (FEATURES.md "Direct-launch links"). Kept in private prefs, never backed up.
 */
class LinkKey(private val prefs:android.content.SharedPreferences){
 val value:String @Synchronized get()=prefs.getString(PREF,null)
  ?:ByteArray(32).also(java.security.SecureRandom()::nextBytes).joinToString(""){"%02x".format(it)}.also{prefs.edit().putString(PREF,it).apply()}
 /** The link in [data] when [given] is this install's key, else null. */
 fun open(data:String?,given:String?):LaunchLink? =
  if(given!=null&&java.security.MessageDigest.isEqual(given.toByteArray(),value.toByteArray()))LaunchLink.parse(data) else null
 companion object {
  const val EXTRA="app.mygs.link_key"
  private const val PREF="link_key"
  fun of(context:android.content.Context)=LinkKey(context.getSharedPreferences("launch_link",android.content.Context.MODE_PRIVATE))
 }
}

/** What a link leads to now: the game to play, wait for the host's library, or one line saying why not. */
sealed interface LinkTarget {
 data class Play(val title:Title,val game:Game):LinkTarget
 data object Wait:LinkTarget
 data class Problem(val message:String):LinkTarget
}

/** [gaveUp]: the wait ran out, so a host that never answered says so. */
fun resolve(link:LaunchLink,views:List<HostView>,titles:List<Title>,gaveUp:Boolean=false):LinkTarget {
 val view=views.firstOrNull{it.host.id==link.host}?:return LinkTarget.Problem("This host is not paired with this device")
 titles.firstNotNullOfOrNull{t->t.copies.firstOrNull{it.hostId==link.host&&it.id==link.game}?.let{LinkTarget.Play(t,it)}}?.let{return it}
 val name=view.host.name
 return when {
  view.status==HostStatus.REMOVED->LinkTarget.Problem("$name no longer trusts this device")
  view.status==HostStatus.ONLINE&&(view.etag!=null||view.games.isNotEmpty())->LinkTarget.Problem("This game is not on $name")
  view.status==HostStatus.OFFLINE->LinkTarget.Problem("$name is offline")
  gaveUp->LinkTarget.Problem("$name did not answer")
  else->LinkTarget.Wait
 }
}

/** Waits up to [timeoutMs] for the hosts' libraries to say where [link] leads; a library still being sorted has not said it yet. */
suspend fun LibraryModel.await(link:LaunchLink,timeoutMs:Long=20_000):LinkTarget =
 kotlinx.coroutines.withTimeoutOrNull(timeoutMs){
  androidx.compose.runtime.snapshotFlow{if(titlesPending)LinkTarget.Wait else resolve(link,views,titles)}.first{it !is LinkTarget.Wait}
 }?:resolve(link,views,titles,gaveUp=true)

/** One game on a launcher: phone shortcuts and the TV's home channel and Watch Next. */
data class HomeEntry(val name:String,val link:LaunchLink,val lastPlayed:Long)

/**
 * The TV channel's and the phone's recent games: installed, not hidden, most recently played first, then
 * favorites. [played] is the game a session just ended on: it leads even before the host's library says so.
 */
fun homeEntries(titles:List<Title>,played:Game?=null,now:Long=0,limit:Int=8):List<HomeEntry> =
 titles.asSequence().filter{!it.hidden}.mapNotNull{t->
  val copies=t.copies.filter{it.installed}
  val game=copies.firstOrNull{played!=null&&it.hostId==played.hostId&&it.id==played.id}?:copies.maxByOrNull{it.lastPlayed}?:return@mapNotNull null
  val last=if(played!=null&&game.hostId==played.hostId&&game.id==played.id)maxOf(now,t.lastPlayed) else t.lastPlayed
  if(last<=0&&!t.favorite)null else HomeEntry(t.name,LaunchLink.of(game),last)
 }.sortedByDescending{it.lastPlayed}.take(limit).toList()
