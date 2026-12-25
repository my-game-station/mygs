package app.mygs.core.launch

import app.mygs.core.hosts.PairedHost
import app.mygs.core.library.Game
import app.mygs.core.library.HostStatus
import app.mygs.core.library.HostView
import app.mygs.core.library.Title
import org.junit.Assert.*
import org.junit.Test
import app.mygs.core.settings.FakePrefs

class LaunchLinkTest {
 private val id="a1".repeat(32)
 private fun game(host:String="h1",gid:String=id,installed:Boolean=true,last:Long=0,favorite:Boolean=false,hidden:Boolean=false)=
  Game(host,gid,"Hades","k",installed,installed,false,"steam",false,favorite=favorite,hidden=hidden,lastPlayed=last)
 private fun view(status:HostStatus,games:List<Game> = emptyList(),etag:String?=null)=
  HostView(PairedHost("h1","Box","10.0.0.2:1",ByteArray(0)),status,games,etag)

 @Test fun a_link_round_trips_with_encoded_values() {
  val link=LaunchLink("ab:cd/ef&x=y é","local games",id)
  val uri=link.uri()
  assertTrue(uri,uri.startsWith("mygs://play?host=ab%3Acd%2Fef%26x%3Dy%20%C3%A9&source=local%20games&game="))
  assertEquals(link,LaunchLink.parse(uri))
  assertEquals(link,LaunchLink.parse(uri.replace("mygs://play?","MyGS://play/?")))
 }

 @Test fun a_bad_link_is_refused() {
  assertNull(LaunchLink.parse(null))
  assertNull(LaunchLink.parse("https://play?host=h&game=$id"))
  assertNull(LaunchLink.parse("mygs://play?game=$id"))
  assertNull(LaunchLink.parse("mygs://play?host=h&game=1234"))
  assertNull(LaunchLink.parse("mygs://play?host=h&game=${id.uppercase()}"))
  assertNull(LaunchLink.parse("mygs://play?host=%zz&game=$id"))
  assertEquals(LaunchLink("h","",id),LaunchLink.parse("mygs://play?host=h&game=$id#x"))
 }

 @Test fun only_a_link_with_this_installs_key_opens() {
  val prefs=FakePrefs()
  val key=LinkKey(prefs)
  val uri=LaunchLink("h1","steam",id).uri()
  val mine=key.value
  assertEquals(64,mine.length);assertEquals(mine,LinkKey(prefs).value)
  assertEquals(LaunchLink("h1","steam",id),key.open(uri,mine))
  // Another app's intent: no key, or a guess.
  assertNull(key.open(uri,null))
  assertNull(key.open(uri,"0".repeat(64)))
  assertNull(key.open(uri,LinkKey(FakePrefs()).value))
  assertNull(key.open("mygs://play?host=h1",mine))
 }

 @Test fun an_unknown_host_or_game_says_so() {
  val link=LaunchLink("h1","steam",id)
  assertEquals(LinkTarget.Problem("This host is not paired with this device"),resolve(link.copy(host="other"),listOf(view(HostStatus.ONLINE)),emptyList()))
  assertEquals(LinkTarget.Wait,resolve(link,listOf(view(HostStatus.CHECKING)),emptyList()))
  assertEquals(LinkTarget.Problem("Box did not answer"),resolve(link,listOf(view(HostStatus.CHECKING)),emptyList(),gaveUp=true))
  assertEquals(LinkTarget.Problem("This game is not on Box"),resolve(link,listOf(view(HostStatus.ONLINE,etag="e")),emptyList()))
  assertEquals(LinkTarget.Problem("Box is offline"),resolve(link,listOf(view(HostStatus.OFFLINE)),emptyList()))
  assertEquals(LinkTarget.Problem("Box no longer trusts this device"),resolve(link,listOf(view(HostStatus.REMOVED)),emptyList()))
  val g=game();val t=Title("k","Hades",listOf(g))
  assertEquals(LinkTarget.Play(t,g),resolve(link,listOf(view(HostStatus.ONLINE,listOf(g),"e")),listOf(t)))
 }

 @Test fun home_rows_are_recent_installed_games_then_favorites() {
  val old=Title("a","Old",listOf(game(gid="b".repeat(64),last=100)))
  val new=Title("b","New",listOf(game(gid="c".repeat(64),last=200)))
  val fav=Title("c","Fav",listOf(game(gid="d".repeat(64),favorite=true)))
  val never=Title("d","Never",listOf(game(gid="e".repeat(64))))
  val hidden=Title("e","Hidden",listOf(game(gid="f".repeat(64),last=300,hidden=true)))
  val missing=Title("f","Missing",listOf(game(gid="0".repeat(64),last=400,installed=false)))
  val titles=listOf(old,new,fav,never,hidden,missing)
  assertEquals(listOf("New","Old","Fav"),homeEntries(titles).map{it.name})
  assertEquals(listOf("Old","New"),homeEntries(titles,played=old.copies[0],now=500,limit=2).map{it.name})
  assertEquals(LaunchLink("h1","steam","c".repeat(64)),homeEntries(titles)[0].link)
 }
}
