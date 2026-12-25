package app.mygs.ui

import android.app.ActivityManager
import android.content.ComponentCallbacks2
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.os.Build
import android.os.Process
import android.os.SystemClock
import android.os.Trace
import android.util.Log
import androidx.collection.LruCache
import app.mygs.receiver.FeatureResponse
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableIntState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import java.io.File
import java.util.concurrent.LinkedBlockingDeque
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import app.mygs.core.art.*
import app.mygs.core.library.*

/**
 * Game art for the TV and the phone, kept small:
 * - decoded at the size it is drawn (never the full file), into hardware bitmaps that live in
 *   GPU memory, not the app heap; a small draw asks the host for its scaled copy ([ArtKind.at]);
 * - a memory cache bounded by bytes, emptied when a game starts or memory runs low ([trim]); backgrounds are kept
 *   apart, so one large picture never pushes the covers out;
 * - files on disk with their ETag ([ArtFiles]): a kept file is drawn at once and checked with
 *   its host afterwards; only a changed one is drawn again;
 * - the covers further on are decoded before their tiles are composed ([preload]): the first page at a start, the
 *   rows past the screen while scrolling ([DecodeAhead]).
 * Decodes of kept files run newest first on their own threads, so a tile never waits behind a download, a check or
 * stale work. Every art thread runs at background priority, below the UI and render threads.
 */
class ArtCache internal constructor(
 folder:File,
 private val online:(hostId:String)->Boolean,
 /** Known offline: such a host is not asked. */
 private val offline:(hostId:String)->Boolean,
 /** The bytes of decoded covers, logos and icons kept in memory. */
 memoryBytes:Int=MEMORY_BYTES,
 /** The bytes of decoded backgrounds kept in memory. */
 wideBytes:Int=WIDE_BYTES,
 /** A kept file decoded at a width; tests give their own. */
 private val decoder:(File,Int)->ImageBitmap?=::decodeFile,
 /** One blocking `GET` of a host's route with an ETag; null when the host did not answer. */
 private val get:(hostId:String,path:String,etag:String?)->FeatureResponse?,
) {
 constructor(context:Context,model:LibraryModel,memoryBytes:Int=MEMORY_BYTES,wideBytes:Int=WIDE_BYTES):this(File(context.cacheDir,"art"),model::online,model::offline,memoryBytes,wideBytes,get={host,path,etag->model.feature(host,"GET",path,etag=etag)})
 private val files=ArtFiles(folder,get)
 private val memory=bitmaps(memoryBytes)
 /** Backgrounds: the one shown and the last few, apart from the covers. */
 private val wide=bitmaps(wideBytes)
 private fun held(kind:ArtKind)=if(kind==ArtKind.BACKGROUND)wide else memory
 // The Launcher keeps only its focus window in the wide cache. Its draw owns the last picture during a wait.
 private var backgroundWindow:Set<String>?=null
 fun retainBackgrounds(games:List<Game>?,px:Int){
  synchronized(inFlight){
   backgroundWindow=games?.mapTo(HashSet()){key(it,ArtKind.BACKGROUND,px)}
   backgroundWindow?.let{keep->wide.snapshot().keys.filterNot(keep::contains).forEach(wide::remove)}
  }
 }
 private fun mayKeep(kind:ArtKind,key:String)=kind!=ArtKind.BACKGROUND||backgroundWindow?.contains(key)!=false
 private val pending=java.util.concurrent.ConcurrentHashMap.newKeySet<String>()
 /** The loads waiting for each picture being loaded now, by key ([load]). */
 private class ArtLoad {
  val subscribers=LinkedHashMap<(ImageBitmap?)->Unit,Boolean>()
  var queued:Pair<ThreadPoolExecutor,Runnable>?=null
  val visible get()=subscribers.containsValue(true)
 }
 private val inFlight=HashMap<String,ArtLoad>()
 private val unchecked=java.util.concurrent.ConcurrentHashMap<String,()->Unit>()
 private val missing=java.util.Collections.newSetFromMap(java.util.concurrent.ConcurrentHashMap<String,Boolean>())
 private val locks=java.util.concurrent.ConcurrentHashMap<String,Any>()
 /** Decodes, newest first; a [preload] queues behind them. */
 private val decodes=lifo(DECODE_THREADS,"mygs-art-decode")
 /** Requests to hosts: a tile's download or badge newest first, the checks of kept files and [warm] behind them. */
 private val network=lifo(2,"mygs-art-net")
 private fun decoding(block:()->Unit){runCatching{decodes.execute(block)}}
 /** Runs on a network thread behind every download a tile waits for, never ahead of a decode. */
 private fun later(block:()->Unit)=behind(network,Runnable{runCatching(block)})
 init{later{files.trim()}}

 /**
  * Counts the changes of the picture at [key] after it was drawn: [rememberArt] reads it again, also one it took from memory.
  * One state per picture, so a change recomposes only the tiles that show it.
  */
 fun redrawn(key:String)=redraws.computeIfAbsent(key){mutableIntStateOf(0)}.intValue
 private val redraws=java.util.concurrent.ConcurrentHashMap<String,MutableIntState>()
 private fun redraw(key:String){redraws.computeIfAbsent(key){mutableIntStateOf(0)}.intValue++}
 /**
  * Decodes the kept [kind] art of [games] behind every load a tile waits for, the first game first; nothing is downloaded.
  * A start's first page is in memory before its tiles ask, and a row further on before it scrolls in.
  */
 fun preload(games:List<Game>,kind:ArtKind,px:Int,ui:(()->Unit)->Unit)=games.forEach{load(it,kind,px,ui,ahead=true){}}

 fun key(game:Game,kind:ArtKind,px:Int)="${game.hostId}/${game.id}/${kind.route}/$px"
 fun cached(game:Game,kind:ArtKind,px:Int):ImageBitmap?=held(kind).get(key(game,kind,px))
 // A reveal belongs to the decoded picture, and this set never keeps an evicted picture alive.
 private val revealedCovers=java.util.Collections.newSetFromMap(java.util.WeakHashMap<ImageBitmap,Boolean>())
 internal fun coverRevealed(image:ImageBitmap?)=image in revealedCovers
 internal fun markCoverRevealed(image:ImageBitmap){revealedCovers.add(image)}
 internal fun frame(game:Game,kind:ArtKind,px:Int):ArtFrame{
  val image=cached(game,kind,px)
  return ArtFrame(image,pending=image==null&&key(game,kind,px) !in missing)
 }

 /** Loads in the background and calls [done] on the UI thread. The return value detaches this subscriber. */
 fun load(game:Game,kind:ArtKind,px:Int,ui:(()->Unit)->Unit,done:(ImageBitmap?)->Unit)=load(game,kind,px,ui,wants=done)
 /** A request near the selection or viewport. Both its decode and fetch queue behind visible requests. */
 fun speculate(game:Game,kind:ArtKind,px:Int,ui:(()->Unit)->Unit,done:(ImageBitmap?)->Unit={})=load(game,kind,px,ui,speculative=true,wants=done)
 /** [ahead] is the kept-file-only preload for other screens and startup. */
 private fun load(game:Game,kind:ArtKind,px:Int,ui:(()->Unit)->Unit,ahead:Boolean=false,speculative:Boolean=false,wants:(ImageBitmap?)->Unit):()->Unit{
  val k=key(game,kind,px)
  val memory=held(kind)
  val subscriber:(ImageBitmap?)->Unit={wants(it)}
  val request=synchronized(inFlight){
   memory.get(k)?.let{
    if(!ahead&&!speculative)unchecked.remove(k)?.let(::later)
    wants(it)
    return {}
   }
   if(k in missing){wants(null);return {}}
   if(ahead&&!pending.add(k))return {}
   if(ahead)null else inFlight[k]?.let{r->
    val promote=!r.visible&&!speculative
    r.subscribers[subscriber]=!speculative
    if(promote)r.queued?.let{(pool,task)->if(pool.remove(task))runCatching{pool.execute(task)}}
    return {detach(k,r,subscriber)}
   }?:ArtLoad().also{it.subscribers[subscriber]=!speculative;inFlight[k]=it}
  }
  fun enqueue(pool:ThreadPoolExecutor,block:()->Unit){
   if(request==null){
    if(pool===decodes&&ahead)behind(pool,Runnable(block)) else runCatching{pool.execute(block)}
    return
   }
   synchronized(inFlight){
    if(inFlight[k]!==request)return
    val task=Runnable{
     synchronized(inFlight){
      if(inFlight[k]!==request)return@Runnable
      request.queued=null
     }
     block()
    }
    request.queued=pool to task
    if(request.visible)runCatching{pool.execute(task)} else behind(pool,task)
   }
  }
  fun done(image:ImageBitmap?,check:(()->Unit)?=null){
   synchronized(inFlight){
    if(request!=null&&inFlight[k]!==request)return
    if(image!=null&&mayKeep(kind,k))memory.put(k,image)
    if(check!=null){
     if(request?.visible!=false)later(check) else unchecked[k]=check
    }
   }
   if(request!=null)ui{
    val callbacks=synchronized(inFlight){
     if(inFlight[k]!==request)emptyList() else {
      inFlight.remove(k)
      request.subscribers.keys.toList().also{request.subscribers.clear()}
     }
    }
    callbacks.forEach{it(image)}
   }
  }
  // The kind the host is asked for: a scaled copy when the draw is small.
  val asked=kind.at(px)
  val queued=SystemClock.uptimeMillis()
  enqueue(decodes) decodeTask@{
   if(ahead)pending.remove(k)
   // A kept file may have been decoded by a startup preload.
   memory.get(k)?.let{done(it);return@decodeTask}
   val seen=files.version(game,asked)
   val kept=files.kept(game,asked)
   if(kept!=null){
    val image=decode(kept,kind,px,queued,game)
    if(image!=null){
     fun check(){
      when(files.late(game,asked,seen,online(game.hostId))){
       Recheck.WAIT->waiting[k]=game.hostId to ::check
       Recheck.SAME->{}
       Recheck.REDRAW->decoding redrawTask@{
        if(!synchronized(inFlight){mayKeep(kind,k)})return@redrawTask
        val changed=files.kept(game,asked)?.let{decode(it,kind,px,SystemClock.uptimeMillis(),game)}
        synchronized(inFlight){
         if(changed!=null){if(mayKeep(kind,k))memory.put(k,changed)}
         else {memory.remove(k);missing.add(k)}
        }
        ui{redraw(k)}
       }
      }
     }
     // A speculative read waits for a visible draw before revalidating its kept file.
     done(image,if(!files.checked(game,asked))::check else null)
     return@decodeTask
    }
    if(files.checked(game,asked)){missing.add(k);done(null);return@decodeTask}
    files.discard(game,asked)
   }
   if(ahead)return@decodeTask
   /** Its host is away or did not answer: asked again once it is online, and the tile drawn again. */
   fun waitForHost()=synchronized(inFlight){
    if(request?.visible!=false)waiting[k]=game.hostId to {if(runCatching{files.fetch(game,asked)}.getOrNull()!=null)ui{redraw(k)}}
   }
   if(offline(game.hostId)){waitForHost();done(null);return@decodeTask}
   enqueue(network){
    val result=runCatching{files.fetch(game,asked)}
    val file=result.getOrNull()
    if(file==null){if(result.isSuccess)missing.add(k) else waitForHost();done(null)}
    else enqueue(decodes){
     val image=decode(file,kind,px,queued,game)
     if(image==null)missing.add(k)
     done(image)
    }
   }
  }
  return if(request==null)({}) else ({detach(k,request,subscriber)})
 }
 private fun detach(key:String,request:ArtLoad,subscriber:(ImageBitmap?)->Unit){
  synchronized(inFlight){
   val visible=request.visible
   request.subscribers.remove(subscriber)
   if(request.subscribers.isEmpty()){
    if(inFlight[key]===request)inFlight.remove(key)
    request.queued?.let{(pool,task)->pool.remove(task)}
   }else if(visible&&!request.visible){
    request.queued?.let{(pool,task)->if(pool.remove(task))behind(pool,task)}
   }
  }
 }
 /**
  * The covers of [games] not kept yet are downloaded to their files in the background, as drawn [px] wide, so the rest
  * of the library is there before it is scrolled to. Nothing is decoded.
  */
 fun warm(games:List<Game>,px:Int=Int.MAX_VALUE){
  val kind=ArtKind.COVER.at(px)
  val todo=games.filter{online(it.hostId)&&warmed.add("${it.hostId}/${it.id}/${kind.route}")}
  // The checks of kept pictures that waited for their host.
  val again=waiting.entries.filter{online(it.value.first)&&waiting.remove(it.key,it.value)}.map{it.value.second}
  again.forEach(::later)
  todo.forEach{g->later{if(online(g.hostId)&&files.kept(g,kind)==null)runCatching{files.fetch(g,kind)}}}
 }
 private val waiting=java.util.concurrent.ConcurrentHashMap<String,Pair<String,()->Unit>>()
 private val warmed=java.util.Collections.newSetFromMap(java.util.concurrent.ConcurrentHashMap<String,Boolean>())
 /**
  * One `MygsArt` line per decode: the kind and width drawn, the size made, and the time it took and waited in the queue.
  */
 private fun decode(file:File,kind:ArtKind,px:Int,queued:Long,game:Game):ImageBitmap?{
  val start=SystemClock.uptimeMillis()
  Trace.beginSection("art.decode")
  val image=try{runCatching{decoder(file,px)}.getOrNull()}finally{Trace.endSection()}
  Log.i(TAG,"decode ${kind.route} $px ${image?.width?:0}x${image?.height?:0} ${SystemClock.uptimeMillis()-start}ms wait ${start-queued}ms")
  return image
 }
 /** A tile first drawn without its picture: one line each, with how long it waited. */
 internal fun late(kind:ArtKind,px:Int,ms:Long){Log.i(TAG,"late ${kind.route} $px ${ms}ms")}

 private fun pageIconKey(hostId:String,sourceId:String,key:String,px:Int)="$hostId/extension/$sourceId/icon/$key/$px"
 fun cachedPageIcon(hostId:String,sourceId:String,key:String,px:Int):ImageBitmap?=
  memory.get(pageIconKey(hostId,sourceId,key,px))

 fun pageIcon(hostId:String,sourceId:String,key:String,px:Int,ui:(()->Unit)->Unit,done:(ImageBitmap?)->Unit){
  val cacheKey=pageIconKey(hostId,sourceId,key,px)
  memory.get(cacheKey)?.let{return done(it)}
  if(cacheKey in missing)return done(null)
  runCatching{network.execute{
   val image=runCatching{
    synchronized(locks.computeIfAbsent(cacheKey){Any()}){
     memory.get(cacheKey)?.let{return@synchronized it}
     if(cacheKey in missing||offline(hostId))return@synchronized null
     val reply=get(hostId,"/mygs/v1/extensions/$sourceId/icon/$key",null)
     if(reply==null||reply.status>=500)return@synchronized null
     val decoded=if(acceptsPageIcon(reply.status,reply.contentType)){
      val body=reply.body
      decodeAt(px,reply.contentType){BitmapFactory.decodeByteArray(body,0,body.size,it)}
     } else null
     if(decoded!=null)memory.put(cacheKey,decoded) else if(reply.status==200||reply.status==404)missing.add(cacheKey)
     decoded
    }
   }.getOrNull()
   ui{done(image)}
  }}
 }

 /** Debug preview only: art made on the device. */
 fun put(game:Game,kind:ArtKind,px:Int,image:ImageBitmap)=held(kind).put(key(game,kind,px),image)
 /**
  * A game starts: queued art work is dropped, so nothing decodes or asks a host during play, and decoded art
  * is freed. Files stay, and each is asked again with its ETag on its next draw; [warm] queues the covers
  * again afterwards. The screens that asked leave composition while a game plays, and ask again on return.
  * The pictures [waiting] for their host keep waiting. The logo of [starting] stays in memory: the launch screen shows it at once.
  */
 fun pause(starting:Game?=null){
  val logo=starting?.let{g->listOf(key(g,ArtKind.TITLE,ArtKind.TITLE_WIDTH),key(g,ArtKind.LOGO,LOGO_PX))}.orEmpty().mapNotNull{k->memory.get(k)?.let{k to it}}
  synchronized(inFlight){inFlight.clear();decodes.queue.clear();network.queue.clear();pending.clear()}
  unchecked.clear();warmed.clear();evict();away()
  logo.forEach{(k,image)->memory.put(k,image)}
 }
 private fun evict(){memory.evictAll();wide.evictAll()}
 /** The app was away (hidden): decoded art stays, and a file decoded from now on is asked again with its ETag. */
 fun away(){missing.clear();files.forget()}
 /**
  * Android's [ComponentCallbacks2.onTrimMemory]: real memory pressure frees decoded art, a plain Home or app switch keeps
  * it. Pressure while on screen keeps this run's checks, so the covers decoded again ask no host.
  */
 fun onTrimMemory(level:Int){
  if(freesArt(level))evict()
  if(level>=ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN)away()
 }
 fun close(){decodes.shutdownNow();network.shutdownNow();pause();waiting.clear()}

 companion object {
  /** Covers at 300 px wide take about 0.5 MB each: about 50 tiles plus logos. A low-RAM or 32-bit phone. */
  const val MEMORY_BYTES=28*1024*1024
  /** The TV's whole shelf of tile covers stays decoded: 64 at 236 px take about 21 MB, the rest is game pages and logos. */
  const val TV_MEMORY_BYTES=48*1024*1024
  /** A phone with room: the covers of every layout and the ones scrolled past. */
  const val PHONE_MEMORY_BYTES=64*1024*1024
  /** Backgrounds: about four at the TV's 960 px, two at a phone's. */
  const val WIDE_BYTES=8*1024*1024
  /** MyGS Launcher: the focused game's art and its two neighbours at 1920x1080. */
  const val LAUNCHER_WIDE_BYTES=3*1920*1080*4
  /** Two decode threads on a 4-core TV, so the UI and render threads keep two cores. */
  val DECODE_THREADS=(Runtime.getRuntime().availableProcessors()-2).coerceIn(2,4)
  private const val TAG="MygsArt"
  /** Memory pressure: running low or critical, or the app in the background list. Not [ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN]. */
  fun freesArt(level:Int)=level>=ComponentCallbacks2.TRIM_MEMORY_BACKGROUND||
   level>=ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW&&level<ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN
  /** The memory budget of a phone: [MEMORY_BYTES] on a low-RAM or 32-bit one. */
  fun phoneBytes(context:Context):Int =
   if(context.getSystemService(ActivityManager::class.java).isLowRamDevice||!Process.is64Bit())MEMORY_BYTES else PHONE_MEMORY_BYTES
 }
}

/** Threads that take the newest task first ([ThreadPoolExecutor.execute]); [behind] queues one after all the others. */
internal fun lifo(threads:Int,name:String)=ThreadPoolExecutor(threads,threads,30,TimeUnit.SECONDS,
 object:LinkedBlockingDeque<Runnable>(){override fun offer(e:Runnable)=offerFirst(e)},background(name)).apply{allowCoreThreadTimeOut(true)}
internal fun behind(pool:ThreadPoolExecutor,task:Runnable){
 if(pool.isShutdown)return
 (pool.queue as LinkedBlockingDeque<Runnable>).addLast(task);pool.prestartAllCoreThreads()
}
private fun bitmaps(bytes:Int)=object:LruCache<String,ImageBitmap>(bytes){
 override fun sizeOf(key:String,value:ImageBitmap)=value.width*value.height*4
}
/** Art threads: below the UI and render threads, which Android boosts. */
internal fun background(name:String)=java.util.concurrent.ThreadFactory{r->
 Thread({Process.setThreadPriority(Process.THREAD_PRIORITY_BACKGROUND);r.run()},name).apply{isDaemon=true}
}

/**
 * [file] decoded [px] wide (never wider than it is), into a hardware bitmap. From Android 9 at exactly that size;
 * before, or when that fails, at the smallest power-of-two step still [px] wide.
 */
private fun decodeFile(file:File,px:Int):ImageBitmap?{
 if(Build.VERSION.SDK_INT>=28)runCatching{
  return ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)){d,info,_->
   val w=info.size.width;val h=info.size.height
   if(w>px)d.setTargetSize(px,maxOf(1,(h.toLong()*px/w).toInt()))
   d.allocator=ImageDecoder.ALLOCATOR_HARDWARE
  }.asImageBitmap()
 }
 return decodeAt(px){BitmapFactory.decodeFile(file.path,it)}
}

/** Decoded at the smallest power-of-two step still [px] wide, into a [config] (hardware) bitmap; [read] decodes with the options it is given. */
private fun decodeAt(px:Int,mediaType:String?=null,config:Bitmap.Config=Bitmap.Config.HARDWARE,read:(BitmapFactory.Options)->Bitmap?):ImageBitmap? {
 val bounds=BitmapFactory.Options().apply{inJustDecodeBounds=true};read(bounds)
 if(bounds.outWidth<=0||(mediaType!=null&&bounds.outMimeType!=mediaType))return null
 var sample=1;while(bounds.outWidth/(sample*2)>=px)sample*=2
 return read(BitmapFactory.Options().apply{inSampleSize=sample;inPreferredConfig=config})?.asImageBitmap()
}

/** The result for this draw. A failed attempt may be tried again when the art is next requested. */
data class ArtFrame(val image:ImageBitmap?,val pending:Boolean=false)

@Composable
fun rememberArtFrame(cache:ArtCache,game:Game?,kind:ArtKind,px:Int,post:(()->Unit)->Unit,cancelOnDispose:Boolean=false,empty:()->Unit={}):ArtFrame {
 if(game==null)return ArtFrame(null)
 val key=cache.key(game,kind,px)
 val redrawn=cache.redrawn(key)
 var frame by remember(cache,key,redrawn){mutableStateOf(cache.frame(game,kind,px))}
 val onEmpty by rememberUpdatedState(empty)
 DisposableEffect(cache,key,redrawn,cancelOnDispose){
  val asked=SystemClock.uptimeMillis()
  val pending=frame.pending
  val detach=if(frame.image==null||cancelOnDispose)cache.load(game,kind,px,post){image->
   frame=ArtFrame(image)
   if(image==null)onEmpty() else if(pending&&kind==ArtKind.COVER&&redrawn==0)cache.late(kind,px,SystemClock.uptimeMillis()-asked)
  } else ({})
  onDispose{if(cancelOnDispose)detach()}
 }
 return frame
}

/** The art of [game], cached at once if ready. [empty] runs when a load has no picture. */
@Composable
fun rememberArt(cache:ArtCache,game:Game?,kind:ArtKind,px:Int,post:(()->Unit)->Unit,empty:()->Unit={}):ImageBitmap? =
 rememberArtFrame(cache,game,kind,px,post,empty=empty).image

/** Keeps one low-priority subscription per game while it remains nearby. */
@Composable
fun PreloadNearby(cache:ArtCache,games:List<Game>,kind:ArtKind,px:Int,post:(()->Unit)->Unit){
 for(game in games){
  val artKey=cache.key(game,kind,px)
  key(artKey){
   DisposableEffect(cache,artKey){
    val detach=cache.speculate(game,kind,px,post)
    onDispose(detach)
   }
  }
 }
}

/**
 * Decodes the kept covers of the [count] games of [games] after [last], the last item on screen, as it changes: about two
 * rows ahead, so a row's covers are in memory before it scrolls in. They queue behind the tiles' own loads ([ArtCache.preload]).
 */
@Composable
fun DecodeAhead(cache:ArtCache,games:List<Game>,px:Int,count:Int,post:(()->Unit)->Unit,last:()->Int){
 LaunchedEffect(cache,games,px,count){
  snapshotFlow(last).collect{i->cache.preload(ahead(games,i,count),ArtKind.COVER,px,post)}
 }
}
/**
 * Loads the logos of the focused game, index [focused] of [games] as it changes (-1 for none), and of those beside it, the
 * nearest first, after every load on screen: moving to a neighbour shows its logo and halo at once. One passed by is let go.
 */
@Composable
fun LogosAround(cache:ArtCache,games:List<Game>,post:(()->Unit)->Unit,focused:()->Int){
 // Read in the effect, not the caller's composition, so a focus move recomposes nothing.
 LaunchedEffect(cache,games){
  val near=LinkedHashMap<Game,()->Unit>()
  try{snapshotFlow(focused).collect{i->
   val now=if(i<0)emptyList() else (listOfNotNull(games.getOrNull(i))+around(games,i,LOGOS_AROUND)).filter{it.hasLogo}
   (near.keys-now.toSet()).forEach{near.remove(it)?.invoke()}
   for(g in now)if(g !in near)near[g]=cache.logoAhead(g,post)
  }}finally{near.values.forEach{it()}}
 }
}
/** Loads [game]'s logo as [TitleArt] draws it, behind every load on screen; the return value lets it go. */
private fun ArtCache.logoAhead(game:Game,post:(()->Unit)->Unit):()->Unit{
 var gone=false;var plain:(()->Unit)?=null
 val baked=speculate(game,ArtKind.TITLE,ArtKind.TITLE_WIDTH,post){if(it==null&&!gone)plain=speculate(game,ArtKind.LOGO,LOGO_PX,post)}
 return {gone=true;baked();plain?.invoke()}
}
/** Logos decoded on each side of the focused game. */
private const val LOGOS_AROUND=2
/** The items up to [n] on each side of index [i] of [items], the nearest first, the next one before the previous. */
internal fun <T> around(items:List<T>,i:Int,n:Int):List<T> =
 (1..n).flatMap{d->listOfNotNull(items.getOrNull(i+d),items.getOrNull(i-d))}

/** The [count] games after index [last]. */
internal fun <T> ahead(games:List<T>,last:Int,count:Int):List<T> =
 games.subList((last+1).coerceIn(0,games.size),(last+1+count).coerceIn(0,games.size))

fun acceptsPageIcon(status: Int, contentType: String): Boolean =
    status == 200 && (contentType == "image/png" || contentType == "image/webp")

/** The badge image of the extension [game] runs through, fetched once per (host, extension, key); null when it has none, is not a PNG or WebP, has not arrived, or the source has a logo of ours ([storeLogo]). */
@Composable
fun rememberBadge(cache:ArtCache,game:Game,px:Int,post:(()->Unit)->Unit):ImageBitmap? {
 if(game.extension.isEmpty()||game.extensionBadge.isEmpty()||storeLogo(game.source)!=null)return null
 var image by remember(game.hostId,game.extension,game.extensionBadge,px){mutableStateOf(cache.cachedPageIcon(game.hostId,game.extension,game.extensionBadge,px))}
 LaunchedEffect(game.hostId,game.extension,game.extensionBadge,px){if(image==null)cache.pageIcon(game.hostId,game.extension,game.extensionBadge,px,post){image=it}}
 return image
}
