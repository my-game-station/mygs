package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class NowPlayingTest {
 private fun game(host:String,id:String,running:Boolean=false,onHost:Boolean=false)=
  Game(host,id,id,id,installed=true,ready=true,running=running,source="steam",hasLogo=false,playedOnHost=onHost)

 @Test fun parsesTheGroupTableAndSkipsDamagedEntries(){
  val body="""{"playing":[
   {"hostId":"h1","gameId":"steam:1","device":"Living room","deviceId":"tv","yours":false,"state":"playing"},
   {"hostId":"h2","gameId":"epic:F","device":"Pixel","deviceId":"me","yours":true,"state":"starting"},
   {"hostId":"h3","gameId":"x","device":"","deviceId":"d"},
   {"gameId":"no-host","device":"D"}]}"""
  assertEquals(listOf(NowPlaying("h1","steam:1","Living room","tv",false,false),NowPlaying("h2","epic:F","Pixel","me",true,true)),parseNowPlaying(body))
  assertEquals(emptyList<NowPlaying>(),parseNowPlaying("""{"playing":[]}"""))
 }

 @Test fun theTableDecidesWhatPlaysOnceKnown(){
  val games=listOf(game("h1","a",running=true),game("h1","b"),game("h2","a",onHost=true))
  // Not known yet: the hosts' own flags.
  assertSame(games,withNowPlaying(games,null))
  assertTrue(games[0].isPlaying);assertTrue(games[2].isPlaying)
  // Known: only the table's entries play, whatever the library said.
  val tv=NowPlaying("h1","b","Living room","tv",false,false)
  val shown=withNowPlaying(games,listOf(tv))
  assertFalse(shown[0].isPlaying);assertTrue(shown[1].isPlaying);assertFalse(shown[2].isPlaying)
  assertEquals("Living room",shown[1].now?.device)
  // The same table again keeps the list; losing the table hands back to the flags.
  assertSame(shown,withNowPlaying(shown,listOf(tv)))
  val lost=withNowPlaying(shown,null)
  assertTrue(lost[0].isPlaying);assertNull(lost[1].now)
 }

 @Test fun oneHostIsAskedAndAnotherWhenItGoes(){
  assertEquals("a",nowPlayingHost(listOf("a","b"),null,emptySet()))
  assertEquals("b",nowPlayingHost(listOf("a","b"),"b",emptySet()))
  assertEquals("a",nowPlayingHost(listOf("a"),"b",emptySet()))
  assertEquals("b",nowPlayingHost(listOf("a","b"),null,setOf("a")))
  assertNull(nowPlayingHost(listOf("a"),null,setOf("a")))
  assertNull(nowPlayingHost(emptyList(),"a",emptySet()))
 }
 @Test fun anOlderHostIsNotAskedAgain(){
  for(code in listOf(400,403,404,405))assertTrue(refusesNowPlaying(code))
  for(code in listOf(500,503,408))assertFalse(refusesNowPlaying(code))
 }
}
