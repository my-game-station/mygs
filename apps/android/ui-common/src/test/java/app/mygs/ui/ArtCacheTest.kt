package app.mygs.ui

import app.mygs.core.art.ArtFiles
import app.mygs.core.art.ArtKind
import app.mygs.core.library.Game
import app.mygs.receiver.FeatureResponse
import org.junit.Assert.*
import org.junit.Test
import java.nio.file.Files
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

class ArtCacheTest {
 private val host="h".repeat(64)
 private val game=Game(host,"a".repeat(64),"Game","",true,true,false,"steam",false)
 private fun reply(status:Int,body:String)=FeatureResponse.decode(
  ("""{"request_id":1,"status":$status,"length":${body.length},"content_type":"image/png","etag":"v1"}"""+"\n"+body).toByteArray(),1)

 /** A request to a host known to be offline holds a load thread until it times out: it waits, and the tile is drawn again when the host is back. */
 @Test fun a_host_known_offline_is_not_asked_and_its_art_is_drawn_when_it_is_back(){
  var off=true
  val asked=AtomicInteger()
  val cache=ArtCache(Files.createTempDirectory("art").toFile(),{!off},{off}){_,_,_->asked.incrementAndGet();reply(200,"art")}
  val posted=LinkedBlockingQueue<()->Unit>()
  val ui:(()->Unit)->Unit={posted.put(it)}
  fun run()=posted.poll(5,TimeUnit.SECONDS)!!.invoke()
  var got:Any?="not called"
  cache.load(game,ArtKind.BACKGROUND,300,ui){got=it};run()
  assertNull(got)
  cache.pageIcon(host,"ext","0123456789abcdef",32,ui){};run()
  assertEquals(0,asked.get())
  // Back online: the waiting picture is fetched and only its own tile is drawn again.
  off=false
  cache.warm(emptyList());run()
  assertEquals(1,asked.get())
  assertEquals(1,cache.redrawn(cache.key(game,ArtKind.BACKGROUND,300)))
  assertEquals(0,cache.redrawn(cache.key(game,ArtKind.COVER,300)))
  cache.close()
 }
 /** Art confirmed in this run and then dropped from memory is drawn from its file while its host is offline, not held back until it returns. */
 @Test fun kept_art_of_a_host_gone_offline_is_drawn_from_its_file(){
  var off=false
  val asked=AtomicInteger()
  val cache=ArtCache(Files.createTempDirectory("art").toFile(),{!off},{off}){_,_,_->asked.incrementAndGet();reply(200,"art")}
  val posted=LinkedBlockingQueue<()->Unit>()
  val ui:(()->Unit)->Unit={posted.put(it)}
  fun run()=posted.poll(5,TimeUnit.SECONDS)!!.invoke()
  cache.load(game,ArtKind.BACKGROUND,300,ui){};run()
  assertEquals(1,asked.get())
  // Another size stands for the same picture evicted from memory: the kept, checked file serves it.
  off=true
  cache.load(game,ArtKind.BACKGROUND,600,ui){};run()
  assertEquals(1,asked.get())
  // Nothing waited for the host: its return draws nothing again.
  off=false
  cache.warm(emptyList())
  assertNull(posted.poll(1,TimeUnit.SECONDS))
  assertEquals(0,cache.redrawn(cache.key(game,ArtKind.BACKGROUND,600)))
  cache.close()
 }

 private class Picture(override val width:Int,override val height:Int):androidx.compose.ui.graphics.ImageBitmap{
  override val colorSpace get()=androidx.compose.ui.graphics.colorspace.ColorSpaces.Srgb
  override val hasAlpha get()=false
  override val config get()=androidx.compose.ui.graphics.ImageBitmapConfig.Argb8888
  override fun readPixels(buffer:IntArray,startX:Int,startY:Int,width:Int,height:Int,bufferOffset:Int,stride:Int){}
  override fun prepareToDraw(){}
 }
 private fun kept(dir:java.io.File,g:Game,kind:ArtKind)=
  ArtFiles(dir){_,_,_->reply(200,"art")}.fetch(g,kind)

 /** A kept cover is decoded while every network thread waits on a host: decodes never queue behind requests. */
 @Test fun a_kept_cover_is_drawn_while_every_request_waits(){
  val dir=Files.createTempDirectory("art").toFile()
  val drawn=game.copy(id="b".repeat(64))
  kept(dir,drawn,ArtKind.THUMB)
  val release=java.util.concurrent.CountDownLatch(1)
  val cache=ArtCache(dir,{true},{false},decoder={_,px->Picture(px,px*3/2)}){_,_,_->release.await();reply(304,"")}
  val posted=LinkedBlockingQueue<()->Unit>()
  // Two downloads hold both network threads.
  cache.load(game,ArtKind.COVER,236,{posted.put(it)}){}
  cache.load(game.copy(id="c".repeat(64)),ArtKind.COVER,236,{posted.put(it)}){}
  var got:androidx.compose.ui.graphics.ImageBitmap?=null
  cache.load(drawn,ArtKind.COVER,236,{posted.put(it)}){got=it}
  posted.poll(5,TimeUnit.SECONDS)!!.invoke()
  assertEquals(236,got?.width)
  release.countDown();cache.close()
 }
 /** Two draws ask for one picture at once (the backdrop and its logo's halo): it is decoded once, and both get it. */
 @Test fun one_picture_asked_twice_at_once_is_decoded_once(){
  val dir=Files.createTempDirectory("art").toFile()
  kept(dir,game,ArtKind.BACKGROUND)
  val decodes=AtomicInteger();val release=java.util.concurrent.CountDownLatch(1)
  val cache=ArtCache(dir,{false},{false},decoder={_,px->decodes.incrementAndGet();release.await();Picture(px,px)}){_,_,_->reply(304,"")}
  val posted=LinkedBlockingQueue<()->Unit>()
  val got=ArrayList<Int?>()
  cache.load(game,ArtKind.BACKGROUND,1920,{posted.put(it)}){got.add(it?.width)}
  cache.load(game,ArtKind.BACKGROUND,1920,{posted.put(it)}){got.add(it?.width)}
  release.countDown()
  posted.poll(5,TimeUnit.SECONDS)!!.invoke()
  assertEquals(listOf(1920,1920),got)
  assertEquals(1,decodes.get())
  // Answered: a later load is a load of its own again, never left waiting.
  cache.load(game,ArtKind.BACKGROUND,1920,{posted.put(it)}){got.add(it?.width)}
  posted.poll(1,TimeUnit.SECONDS)?.invoke()
  assertEquals(3,got.size)
  cache.close()
 }
 @Test fun disposing_one_subscriber_keeps_the_shared_load_for_the_other(){
  val dir=Files.createTempDirectory("art").toFile()
  kept(dir,game,ArtKind.THUMB)
  val decoded=AtomicInteger()
  val release=java.util.concurrent.CountDownLatch(1)
  val cache=ArtCache(dir,{false},{false},decoder={_,px->decoded.incrementAndGet();release.await();Picture(px,px)}){_,_,_->null}
  val posted=LinkedBlockingQueue<()->Unit>()
  val ui:(()->Unit)->Unit={posted.put(it)}
  try{
   val cancel=cache.load(game,ArtKind.COVER,236,ui){fail("Disposed callback ran")}
   var width=0
   cache.load(game,ArtKind.COVER,236,ui){width=it?.width?:0}
   cancel()
   release.countDown()
   checkNotNull(posted.poll(5,TimeUnit.SECONDS)).invoke()
   assertEquals(236,width)
   assertEquals(1,decoded.get())
  }finally{release.countDown();cache.close();dir.deleteRecursively()}
 }

 @Test fun a_visible_cover_promotes_a_shared_request_and_obsolete_preloads_are_dropped(){
  val dir=Files.createTempDirectory("art").toFile()
  val blockers=(0 until ArtCache.DECODE_THREADS).map{game.copy(id="$it".repeat(64))}
  val (stale,near,visible)=listOf("d","e","f").map{game.copy(id=it.repeat(64))}
  (blockers+listOf(stale,near,visible)).forEach{kept(dir,it,ArtKind.THUMB)}
  val blocked=java.util.concurrent.CountDownLatch(blockers.size)
  val release=java.util.concurrent.Semaphore(0)
  val decoded=LinkedBlockingQueue<String>()
  val cache=ArtCache(dir,{false},{false},decoder={file,px->
   val id=file.name.substringBefore('-')
   if(blockers.any{it.id==id}){blocked.countDown();release.acquire()}else decoded.put(id)
   Picture(px,px)
  }){_,_,_->null}
  val ui:(()->Unit)->Unit={it()}
  try{
   blockers.forEach{cache.load(it,ArtKind.COVER,236,ui){}}
   assertTrue(blocked.await(5,TimeUnit.SECONDS))
   val cancel=cache.speculate(stale,ArtKind.COVER,236,ui)
   cache.speculate(near,ArtKind.COVER,236,ui)
   cache.speculate(visible,ArtKind.COVER,236,ui)
   cache.load(visible,ArtKind.COVER,236,ui){}
   cancel()
   release.release()
   assertEquals(visible.id,decoded.poll(5,TimeUnit.SECONDS))
   assertEquals(near.id,decoded.poll(5,TimeUnit.SECONDS))
   assertNull(decoded.poll(300,TimeUnit.MILLISECONDS))
  }finally{release.release(blockers.size);cache.close();dir.deleteRecursively()}
 }
 /** [ArtCache.preload] decodes kept files only and asks no host for the rest. */
 @Test fun a_preload_decodes_kept_covers_and_downloads_nothing(){
  val dir=Files.createTempDirectory("art").toFile()
  val keptGame=game.copy(id="b".repeat(64))
  kept(dir,keptGame,ArtKind.THUMB)
  val asked=AtomicInteger();val decoded=LinkedBlockingQueue<Int>()
  val cache=ArtCache(dir,{false},{false},decoder={_,px->decoded.put(px);Picture(px,px)}){_,_,_->asked.incrementAndGet();reply(200,"art")}
  cache.preload(listOf(game,keptGame),ArtKind.COVER,236){}
  assertEquals(236,decoded.poll(5,TimeUnit.SECONDS))
  assertNull(decoded.poll(300,TimeUnit.MILLISECONDS))
  assertEquals(0,asked.get())
  cache.close()
 }
 /** A game starts: the covers queued to download behind the running requests are dropped, and warmed again afterwards. */
 @Test fun a_pause_drops_queued_art_work_and_a_later_warm_queues_it_again(){
  val release=java.util.concurrent.CountDownLatch(1);val asked=AtomicInteger()
  val cache=ArtCache(Files.createTempDirectory("art").toFile(),{true},{false},decoder={_,px->Picture(px,px)}){_,_,_->asked.incrementAndGet();release.await();reply(200,"art")}
  val games=(0 until 6).map{game.copy(id="$it".repeat(64))}
  // Two downloads hold both network threads; the other four wait behind them.
  cache.warm(games)
  val until=System.currentTimeMillis()+5000
  while(asked.get()<2&&System.currentTimeMillis()<until)Thread.sleep(10)
  cache.pause()
  release.countDown()
  Thread.sleep(300)
  assertEquals(2,asked.get())
  cache.warm(games)
  while(asked.get()<6&&System.currentTimeMillis()<until+5000)Thread.sleep(10)
  assertEquals(6,asked.get())
  cache.close()
 }
 /** The launch screen draws the starting game's logo at once: it is the one picture a start leaves in memory. */
 @Test fun a_pause_keeps_only_the_starting_games_logo(){
  val dir=Files.createTempDirectory("art").toFile();val starting=game.copy(hasLogo=true);val other=starting.copy(id="b".repeat(64))
  for(g in listOf(starting,other)){kept(dir,g,ArtKind.TITLE);kept(dir,g,ArtKind.COVER)}
  val cache=ArtCache(dir,{false},{false},decoder={_,px->Picture(px,px)}){_,_,_->reply(304,"")}
  val drawn=LinkedBlockingQueue<Boolean>()
  try{
   for(g in listOf(starting,other)){cache.load(g,ArtKind.TITLE,ArtKind.TITLE_WIDTH,{it()}){drawn.put(it!=null)};cache.load(g,ArtKind.COVER,300,{it()}){drawn.put(it!=null)}}
   repeat(4){assertEquals(true,drawn.poll(5,TimeUnit.SECONDS))}
   cache.pause(starting)
   assertNotNull(cache.cached(starting,ArtKind.TITLE,ArtKind.TITLE_WIDTH))
   assertNull(cache.cached(starting,ArtKind.COVER,300))
   assertNull(cache.cached(other,ArtKind.TITLE,ArtKind.TITLE_WIDTH))
   cache.pause()
   assertNull(cache.cached(starting,ArtKind.TITLE,ArtKind.TITLE_WIDTH))
  }finally{cache.close();dir.deleteRecursively()}
 }

 @Test fun a_completion_posted_before_pause_cannot_consume_a_new_load(){
  val dir=Files.createTempDirectory("art").toFile()
  kept(dir,game,ArtKind.BACKGROUND)
  val cache=ArtCache(dir,{false},{false},decoder={_,px->Picture(px,px)}){_,_,_->reply(304,"")}
  val posted=LinkedBlockingQueue<()->Unit>()
  val ui:(()->Unit)->Unit={posted.put(it)}
  try{
   var callbacks=0
   cache.load(game,ArtKind.BACKGROUND,300,ui){fail("Paused callback ran")}
   val old=checkNotNull(posted.poll(5,TimeUnit.SECONDS))
   cache.pause()
   cache.load(game,ArtKind.BACKGROUND,300,ui){callbacks++}
   val fresh=checkNotNull(posted.poll(5,TimeUnit.SECONDS))
   old()
   assertEquals(0,callbacks)
   fresh()
   assertEquals(1,callbacks)
  }finally{cache.close();dir.deleteRecursively()}
 }

 @Test fun a_missing_cover_is_unavailable_instead_of_pending(){
  val dir=Files.createTempDirectory("art").toFile()
  val cache=ArtCache(dir,{true},{false}){_,_,_->reply(404,"")}
  val posted=LinkedBlockingQueue<()->Unit>()
  try{
   assertTrue(cache.frame(game,ArtKind.COVER,600).pending)
   cache.load(game,ArtKind.COVER,600,{posted.put(it)}){assertNull(it)}
   checkNotNull(posted.poll(5,TimeUnit.SECONDS)).invoke()
   assertFalse(cache.frame(game,ArtKind.COVER,600).pending)
  }finally{cache.close();dir.deleteRecursively()}
 }
 @Test fun a_preloaded_neighbour_is_ready_from_memory_on_focus(){
  val dir=Files.createTempDirectory("art").toFile()
  val picture=Picture(1920,1080)
  val cache=ArtCache(dir,{true},{false},decoder={_,_->picture}){_,_,_->reply(200,"art")}
  val posted=LinkedBlockingQueue<()->Unit>()
  try{
   cache.retainBackgrounds(listOf(game),1920)
   assertTrue(cache.frame(game,ArtKind.BACKGROUND,1920).pending)
   cache.speculate(game,ArtKind.BACKGROUND,1920,{posted.put(it)})
   checkNotNull(posted.poll(5,TimeUnit.SECONDS)).invoke()
   val focused=cache.frame(game,ArtKind.BACKGROUND,1920)
   assertSame(picture,focused.image)
   assertFalse(focused.pending)
  }finally{cache.close();dir.deleteRecursively()}
 }
 @Test fun the_backdrop_window_evicts_old_images_and_drops_late_decodes_outside_it(){
  val dir=Files.createTempDirectory("art").toFile()
  val near=game.copy(id="b".repeat(64));val stale=game.copy(id="c".repeat(64))
  kept(dir,stale,ArtKind.BACKGROUND)
  val started=java.util.concurrent.CountDownLatch(1)
  val release=java.util.concurrent.CountDownLatch(1)
  val cache=ArtCache(dir,{false},{false},decoder={_,px->started.countDown();release.await();Picture(px,1080)}){_,_,_->null}
  val posted=LinkedBlockingQueue<()->Unit>()
  try{
   cache.put(game,ArtKind.BACKGROUND,1920,Picture(1920,1080))
   cache.load(stale,ArtKind.BACKGROUND,1920,{posted.put(it)}){assertNotNull(it)}
   assertTrue(started.await(5,TimeUnit.SECONDS))
   cache.retainBackgrounds(listOf(near),1920)
   assertNull(cache.cached(game,ArtKind.BACKGROUND,1920))
   release.countDown()
   checkNotNull(posted.poll(5,TimeUnit.SECONDS)).invoke()
   assertNull(cache.cached(stale,ArtKind.BACKGROUND,1920))
  }finally{release.countDown();cache.close();dir.deleteRecursively()}
 }
 /** Memory pressure while on screen frees decoded art only: a picture the host has none of is not asked for again. */
 @Test fun memory_pressure_on_screen_keeps_what_this_run_learned(){
  val asked=AtomicInteger()
  val cache=ArtCache(Files.createTempDirectory("art").toFile(),{true},{false}){_,_,_->asked.incrementAndGet();reply(404,"")}
  val posted=LinkedBlockingQueue<()->Unit>()
  fun load(){cache.load(game,ArtKind.COVER,600,{posted.put(it)}){};posted.poll(5,TimeUnit.SECONDS)?.invoke()}
  load();assertEquals(1,asked.get())
  cache.onTrimMemory(android.content.ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW)
  cache.load(game,ArtKind.COVER,600,{posted.put(it)}){}
  assertEquals(1,asked.get())
  // Hidden: a picture is asked again on its next draw.
  cache.onTrimMemory(android.content.ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN)
  load();assertEquals(2,asked.get())
  cache.close()
 }
 @Test fun only_memory_pressure_frees_decoded_art(){
  assertFalse(ArtCache.freesArt(android.content.ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN))
  assertFalse(ArtCache.freesArt(android.content.ComponentCallbacks2.TRIM_MEMORY_RUNNING_MODERATE))
  assertTrue(ArtCache.freesArt(android.content.ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW))
  assertTrue(ArtCache.freesArt(android.content.ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL))
  assertTrue(ArtCache.freesArt(android.content.ComponentCallbacks2.TRIM_MEMORY_BACKGROUND))
  assertTrue(ArtCache.freesArt(android.content.ComponentCallbacks2.TRIM_MEMORY_COMPLETE))
 }
 @Test fun the_games_ahead_are_the_ones_after_the_last_on_screen(){
  val games=(0 until 20).toList()
  assertEquals((12 until 24).filter{it<20},ahead(games,11,12))
  assertEquals((0 until 12).toList(),ahead(games,-1,12))
  assertEquals(emptyList<Int>(),ahead(games,19,12))
 }
 /** At a start every host is still being checked: a picture that could not be read then is no picture its host does not have. */
 @Test fun art_that_failed_while_its_host_was_checked_is_drawn_once_it_is_online(){
  var up=false
  val asked=AtomicInteger()
  val cache=ArtCache(Files.createTempDirectory("art").toFile(),{up},{false}){_,_,_->asked.incrementAndGet();if(up)reply(200,"art") else null}
  val posted=LinkedBlockingQueue<()->Unit>()
  val ui:(()->Unit)->Unit={posted.put(it)}
  fun run()=posted.poll(5,TimeUnit.SECONDS)!!.invoke()
  var got:Any?="not called"
  cache.load(game,ArtKind.COVER,300,ui){got=it};run()
  assertNull(got);assertTrue(asked.get()>=1);assertEquals(0,cache.redrawn(cache.key(game,ArtKind.COVER,300)))
  up=true
  cache.warm(emptyList());run()
  assertEquals(1,cache.redrawn(cache.key(game,ArtKind.COVER,300)))
  cache.close()
 }
}
