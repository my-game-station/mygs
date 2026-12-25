package app.mygs.core.library

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import app.mygs.core.hosts.PairedHost

class JobMatchTest {
 private fun game(source:String,sourceId:String,id:String="a".repeat(64))=Game("h",id,"Game","game",false,false,false,source,false,sourceId)
 private fun job(store:String,gameId:String,kind:String="download",category:String="downloads",state:String="running",ext:String?=null)=
  GameJob(kind,store,gameId,state,"","","",null,1.0,1,id="j",category=category,extension=ext?.let{TvJobExtension("i","Build",it)})

 @Test fun steamJobsAreKeyedStoreColonApp(){
  assertTrue(jobMatches(job("steam","steam:620"),game("steam","620")))
  assertFalse(jobMatches(job("steam","steam:621"),game("steam","620")))
  // A bare id (older host) still matches.
  assertTrue(jobMatches(job("steam","620"),game("steam","620")))
 }
 @Test fun epicMatchesWhicheverStoreWordEachSideUses(){
  assertTrue(jobMatches(job("epic","epic:Fish"),game("epicgames","Fish")))
  assertFalse(jobMatches(job("steam","steam:Fish"),game("epicgames","Fish")))
 }
 @Test fun advertisedRegistryStoreTakesPrecedenceOverLibrarySource(){
  val copy=game("library-source","42").copy(store="registry-store")
  assertTrue(jobMatches(job("registry-store","registry-store:42"),copy))
  assertFalse(jobMatches(job("library-source","library-source:42"),copy))
 }
 @Test fun gogAndAmazon(){
  assertTrue(jobMatches(job("gog","gog:1207658924"),game("gog","1207658924")))
  assertTrue(jobMatches(job("amazon","amazon:amzn1.adg.product.x"),game("amazon","amzn1.adg.product.x")))
  assertFalse(jobMatches(job("gog","gog:1"),game("amazon","1")))
 }
 @Test fun localGamesWithoutAStoreIdNeverMatch(){
  assertFalse(jobMatches(job("local","local:"),game("local","")))
 }
 @Test fun extensionStoresAndEmulatorsMatchByLibraryGame(){
  assertTrue(jobMatches(job("ubisoft","ubisoft:635"),game("ubisoft","635")))
  val g=game("ps5","CUSA00001")
  assertTrue(jobMatches(job("astroport","adapter-id",kind="extension",category="game",ext=g.id),g))
  assertFalse(jobMatches(job("astroport","adapter-id",kind="extension",category="game",ext="b".repeat(64)),g))
  assertEquals(null,jobFor(g,listOf(job("astroport","adapter-id",kind="extension",category="background",ext=g.id))))
 }
 @Test fun pollsFastOnlyWhileAJobMoves(){
  val host=PairedHost("h","H","1.2.3.4:1",ByteArray(0))
  fun views(vararg states:String)=listOf(HostView(host),HostView(host.copy(id="i"),jobs=states.map{job("steam","steam:1",state=it)}))
  assertEquals(LibraryModel.POLL_MS,pollInterval(views()))
  assertEquals(LibraryModel.POLL_MS,pollInterval(views("completed","failed","cancelled")))
  for(s in listOf("queued","running","waiting_retry"))assertEquals(s,LibraryModel.ACTIVE_POLL_MS,pollInterval(views("completed",s)))
  for(s in listOf("paused_by_user","paused_while_playing","needs_owner"))assertEquals(s,LibraryModel.POLL_MS,pollInterval(views(s)))
 }
 @Test fun storeNames(){
  assertEquals("GOG",sourceName("gog"))
  assertEquals("Amazon Games",sourceName("amazon"))
  assertEquals("Ubisoft Connect",sourceName("ubisoft"))
  assertEquals("KytyPS5",sourceName("kytyps5"))
 }
 /** The shelf's index answers as [jobFor] does, for every mix of jobs and games. */
 @Test fun the_index_of_a_hosts_jobs_finds_what_a_search_finds(){
  val r=java.util.Random(7)
  fun <T> any(vararg v:T)=v[r.nextInt(v.size)]
  repeat(400){
   val jobs=List(r.nextInt(14)){i->
    GameJob(any("download","uninstall","extension","update"),any("steam","epic","Epic Games","gog"),any("steam:1","1","epic:1","gog:2","2",""),
     any("running","completed","failed","queued","cancelled"),"","","",null,r.nextInt(3).toDouble(),r.nextInt(3).toLong(),id="j$i",
     category=any("downloads","game","background"),extension=any(null,TvJobExtension("i","Build","a"),TvJobExtension("i","Build","b"),TvJobExtension("i","Build",null)),
     lastErrorCode=any(null,"not-installed"))
   }
   val index=JobIndex(jobs)
   for(source in listOf("steam","epicgames","gog"))for(id in listOf("1","2",""))for(own in listOf("a","b","c")){
    val g=game(source,id,own).copy(store=any(null,source))
    assertSame("$jobs $g",jobFor(g,jobs),index.of(g))
   }
  }
 }
}
