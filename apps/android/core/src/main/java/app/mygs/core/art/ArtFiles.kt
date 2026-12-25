package app.mygs.core.art

import app.mygs.receiver.FeatureResponse
import java.io.File
import app.mygs.core.library.*

/** What [ArtFiles.late] found: the host was not asked or did not answer, the picture drawn is current, or it changed. */
enum class Recheck{ WAIT, SAME, REDRAW }
enum class ArtKind(val route:String){
 COVER("cover"), BACKGROUND("background"), LOGO("logo"),
 /** Copies a host scales once for small screens: the cover in 300x450, the background in 1280x720, the logo in 640x360. */
 THUMB("thumb"), BACKDROP("backdrop"), MARK("mark"),
 /**
  * The logo with its halo in one picture, made by the host for every device: the logo's visible part, at
  * most 640x360, with [TITLE_MARGIN] pixels round it. A host from before it, or one that cannot make it, has none:
  * the plain [LOGO] stands in.
  */
 TITLE("title");
 val isLogo get()=full==LOGO||this==TITLE
 /** The full-size art a scaled copy is made from, itself for a full-size kind: what a host from before the copies is asked. */
 val full:ArtKind get()=when(this){THUMB->COVER;BACKDROP->BACKGROUND;MARK->LOGO;else->this}
 /**
  * The kind asked of the host for this art drawn [px] wide: the scaled copy for every logo, for a background at most
  * [BACKDROP_WIDTH] wide and for a cover at most [THUMB_WIDTH] wide; the host's largest art for a wider draw.
  */
 fun at(px:Int):ArtKind=when(this){COVER->if(px<=THUMB_WIDTH)THUMB else COVER;BACKGROUND->if(px<=BACKDROP_WIDTH)BACKDROP else BACKGROUND;LOGO->MARK;else->this}
 companion object{ const val THUMB_WIDTH=300
  /** The halo's room on every side of a [TITLE], in its pixels, and the widest one with it. */
  const val TITLE_MARGIN=48
  const val TITLE_WIDTH=640+2*TITLE_MARGIN
  /** The host's backdrop copy is 1280x720 (host_library/tile.rs): a wallpaper filling a 1920 px screen asks for the full background. */
  const val BACKDROP_WIDTH=1280 }
}

/**
 * Art files on disk with their ETag: the persistent image cache. A kept file is drawn at once
 * ([kept]) and checked with its host afterwards ([fetch], one conditional `GET` per file and
 * app run), so a start downloads only what changed. The folder is bounded ([trim]): the files
 * used longest ago go first. [feature] is one blocking `GET` of a host's route with the ETag
 * kept from before; null when the host did not answer.
 */
class ArtFiles(private val folder:File,private val feature:(hostId:String,path:String,etag:String?)->FeatureResponse?) {
 init{folder.mkdirs()}
 private val locks=java.util.concurrent.ConcurrentHashMap<String,Any>()
 private val revalidated=java.util.Collections.newSetFromMap(java.util.concurrent.ConcurrentHashMap<String,Boolean>())
 private fun dir(game:Game)=File(folder,game.hostId.take(16))
 private fun file(game:Game,kind:ArtKind)=File(dir(game),"${game.id}-${kind.route}")
 private fun name(game:Game,kind:ArtKind)="${game.hostId}/${game.id}/${kind.route}"
 private val versions=java.util.concurrent.ConcurrentHashMap<String,Int>()
 /** Hosts from before the scaled kinds (their permission table refuses the route): asked for the full-size art until the app restarts. */
 private val older=java.util.concurrent.ConcurrentHashMap.newKeySet<String>()
 /** Scaled copies a host answered 404 for: the full-size art is asked instead until the app restarts. */
 private val uncopied=java.util.concurrent.ConcurrentHashMap.newKeySet<String>()
 /** The kind [game]'s host is asked for when [kind] is wanted. */
 private fun served(game:Game,kind:ArtKind)=if(game.hostId in older||name(game,kind) in uncopied)kind.full else kind
 /** Counts the changes a host reported for this art in this run: a picture drawn at an older count is stale. */
 fun version(game:Game,kind:ArtKind)=versions[name(game,served(game,kind))]?:0
 /**
  * The background check of a kept file that was drawn at [seen] ([version]). Only a host that is [online] is asked:
  * a request to one that is off holds a load thread until it times out. [Recheck.WAIT] means ask again once it is.
  */
 fun late(game:Game,kind:ArtKind,seen:Int,online:Boolean):Recheck {
  if(!online)return Recheck.WAIT
  runCatching{recheck(game,kind)}
  return when{!checked(game,kind)->Recheck.WAIT;version(game,kind)==seen->Recheck.SAME;else->Recheck.REDRAW}
 }

 /**
  * The file kept from before, with no request; [checked] says whether its host confirmed it in this run. Until a scaled
  * copy is kept, the full-size file stands in for it: drawn at once, and its check fetches the copy. The other way, the
  * background's copy stands in for a full background not downloaded yet (a wide wallpaper), so a slide is never blank.
  */
 fun kept(game:Game,kind:ArtKind):File?{
  if(kind.isLogo&&!game.hasLogo)return null
  val k=served(game,kind)
  return file(game,k).takeIf{it.isFile}?:file(game,k.full).takeIf{k!=k.full&&it.isFile}
   ?:file(game,ArtKind.BACKDROP).takeIf{k==ArtKind.BACKGROUND&&it.isFile}
 }
 fun checked(game:Game,kind:ArtKind)=name(game,served(game,kind)) in revalidated
 /** A kept file that cannot be decoded: it and its ETag go, so the next [fetch] downloads it again. */
 fun discard(game:Game,kind:ArtKind){
  kept(game,kind)?.let(::drop)
  served(game,kind).let{revalidated.remove(name(game,it));revalidated.remove(name(game,it.full))}
 }
 /** The app was away (hidden, or a game played): each file is asked again once with its ETag, so a picture changed meanwhile is drawn. */
 fun forget()=revalidated.clear()

 /** The file after asking its host (once per run); null when the host has none. Throws when nothing is kept and the host does not answer. */
 fun fetch(game:Game,kind:ArtKind):File?=recheck(game,kind).first
 /** As [fetch], with whether the host's answer changed what [kept] gave before. */
 fun recheck(game:Game,wanted:ArtKind):Pair<File?,Boolean> {
  val kind=served(game,wanted)
  val dir=dir(game).apply{mkdirs()}
  val file=file(game,kind);val tag=File(file.path+".etag")
  val name=name(game,kind)
  if(kind.isLogo&&!game.hasLogo)return null to false
  // One fetch per file at a time: a tile and the game page may ask for the same art at two sizes.
  synchronized(locks.computeIfAbsent(name){Any()}){
   if(file.isFile&&name in revalidated)return file to false
   val reply=feature(game.hostId,"/mygs/v1/art/${game.id}/${kind.route}",if(file.isFile)tag.takeIf{it.isFile}?.readText() else null)
   // Only a clear answer settles the file for this run; a host error asks again next time.
   if(reply?.status==200||reply?.status==304||reply?.status==404)revalidated.add(name)
   val status=reply?.status
   // A host from before the scaled kinds answers 400: its permission table does not list them, so the route is refused unread.
   if(status==400&&kind!=kind.full){older.add(game.hostId);return recheck(game,wanted)}
   // A 404 for a copy may come from a host whose routes lack the scaled kinds: only the full kind's own 404 deletes the full-size file.
   if(status==404&&kind!=kind.full){
    val dropped=file.delete();drop(file);uncopied.add(name)
    if(dropped)versions.merge(name(game,kind.full),1,Int::plus)
    return recheck(game,wanted).let{it.first to (it.second||dropped)}
   }
   return when {
    reply!=null&&status==200&&reply.body.isNotEmpty()->{val tmp=File(dir,file.name+".tmp");tmp.writeBytes(reply.body);tmp.renameTo(file);reply.etag?.let{tag.writeText(it)}?:tag.delete();versions.merge(name,1,Int::plus);file to true}
    // Unchanged: marked as used now, so [trim] keeps what is still shown.
    status==304->{file.setLastModified(System.currentTimeMillis());file to false}
    // The host has none now (removed on the desktop): the old file must not come back later.
    status==200||status==404->{
     drop(file)
     versions.merge(name,1,Int::plus);null to true
    }
    // Not answering, failing or busy (a timeout or too many calls on the shared connection): the file kept from
    // before, else try again later.
    status==null||status>=500||status==408||status==429->(file.takeIf{it.isFile}?:throw java.io.IOException("host not answering")) to false
    else->null to false
   }
  }
 }

 /** Deletes the files used longest ago until the folder holds at most [maxBytes]. */
 fun trim(maxBytes:Long=MAX_BYTES){
  // Halos and tones the apps made themselves before the host baked them.
  folder.walkTopDown().filter{it.isFile&&(it.name.endsWith(".look")||it.name.endsWith(".tones"))}.toList().forEach{it.delete()}
  val files=folder.walkTopDown().filter{it.isFile}.map{Triple(it,it.length(),it.lastModified())}.toList()
  var total=files.sumOf{it.second}
  for((file,size,_) in files.sortedBy{it.third}){if(total<=maxBytes)break;if(file.delete())total-=size}
 }
 /** [file] and its ETag. */
 private fun drop(file:File){file.delete();File(file.path+".etag").delete()}

 companion object {
  /** About a thousand covers and backgrounds; a TV has little storage. */
  const val MAX_BYTES=256L*1024*1024
 }
}
