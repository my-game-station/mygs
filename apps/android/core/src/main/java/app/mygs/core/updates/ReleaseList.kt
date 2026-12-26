package app.mygs.core.updates

import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

private const val RELEASES="https://files.mygamestation.app/updates/releases.json"
/** Where a release's files are. The list cannot name another place, so whoever controls only the list cannot bring in a file of their own. */
private const val DOWNLOAD="https://github.com/my-game-station/mygs/releases/download/"
private const val MAX_LIST=4L*1024*1024
private const val TIMEOUT_MS=30_000
private val VERSION=Regex("(\\d{1,9})\\.(\\d{1,9})\\.(\\d{1,9})(?:-([0-9A-Za-z.-]{1,20}))?")
private val DIGEST=Regex("sha256:([0-9a-fA-F]{64})")

/** `X.Y.Z` with an optional `-pre.release` part, which sorts below its release: the desktop app's order. */
internal class ReleaseVersion private constructor(private val numbers:List<Long>,private val pre:List<Pair<String,Long>>):Comparable<ReleaseVersion> {
 override fun compareTo(other:ReleaseVersion):Int {
  for((a,b) in numbers.zip(other.numbers))if(a!=b)return a.compareTo(b)
  if(pre.isEmpty()||other.pre.isEmpty())return other.pre.size.coerceAtMost(1)-pre.size.coerceAtMost(1)
  for((a,b) in pre.zip(other.pre))compareValuesBy(a,b,{it.first},{it.second}).let{if(it!=0)return it}
  return pre.size.compareTo(other.pre.size)
 }
 companion object {
  fun parse(text:String):ReleaseVersion? {
   val parts=VERSION.matchEntire(text)?.groupValues?:return null
   return ReleaseVersion(parts.subList(1,4).map{it.toLong()},parts[4].split('.').filter{it.isNotEmpty()}.map{id->
    // `beta10` is above `beta9`, and a word alone is below the same word with a number.
    val word=id.trimEnd{it in '0'..'9'}
    word to (id.drop(word.length).toLongOrNull()?:-1L)
   })
  }
 }
}

/** One app's APK of a published release. */
internal data class ReleaseFile(val version:String,val url:String,val sha256:String) {
 /** The downloaded [archive] is this release of the installed app: same package and signer, and newer. */
 fun acceptsArchive(installed:AppVersion,archive:AppVersion?,archiveVersion:String?)=
  archive!=null&&archiveVersion==version&&archive.updates(installed)
}

/**
 * The newest release in [list] above [installed] that carries [app]'s APK at its one right address with a SHA-256.
 * Pre-releases only while the installed version is itself one: whoever starts on a pre-release goes on to the next, and
 * to the first full release, after which only full releases follow.
 */
internal fun newestRelease(list:String,app:String,installed:String):ReleaseFile? {
 val current=ReleaseVersion.parse(installed)?:return null
 val releases=JSONArray(list).objects()
 val testing=releases.any{it.optString("tag_name")=="v$installed"&&it.optBoolean("prerelease")}
 return releases.filter{!it.optBoolean("draft")&&(testing||!it.optBoolean("prerelease"))}.mapNotNull{release->
  val tag=release.optString("tag_name")
  if(!tag.startsWith("v"))return@mapNotNull null
  val version=ReleaseVersion.parse(tag.drop(1))?.takeIf{it>current}?:return@mapNotNull null
  releaseFile(release,app,tag.drop(1))?.let{version to it}
 }.maxByOrNull{it.first}?.second
}

private fun releaseFile(release:JSONObject,app:String,version:String):ReleaseFile? {
 val name=fileName(app,version)
 val url=address(app,version)
 val asset=release.optJSONArray("assets")?.objects()?.firstOrNull{it.optString("name")==name&&it.optString("browser_download_url")==url}
 val sum=DIGEST.matchEntire(asset?.optString("digest").orEmpty())?:return null
 return ReleaseFile(version,url,sum.groupValues[1].lowercase())
}

private fun fileName(app:String,version:String)="mygs-$app-$version.apk"
private fun address(app:String,version:String)="${DOWNLOAD}v$version/${fileName(app,version)}"

/** A release found earlier, from its kept [version] and [sha256] as strictly as from the list; null unless above [installed]. */
internal fun keptRelease(app:String,version:String,sha256:String,installed:String):ReleaseFile? {
 val current=ReleaseVersion.parse(installed)?:return null
 if(ReleaseVersion.parse(version)?.let{it>current}!=true||!DIGEST.matches("sha256:$sha256"))return null
 return ReleaseFile(version,address(app,version),sha256)
}

private fun JSONArray.objects()=(0 until length()).mapNotNull(::optJSONObject)

/** The newer of a host's offer and the public one; the host's when they are the same version, as it is nearer. */
internal fun <T> bestOffer(host:T?,online:T?,version:(T)->String):T? {
 if(host==null||online==null)return host?:online
 val near=ReleaseVersion.parse(version(host))?:return online
 return if(ReleaseVersion.parse(version(online))!!>near)online else host
}

/**
 * The public list of releases and its files, for [app] (`phone`, `tv` or `launcher`). A request carries nothing about the
 * user or the device. [test], only in builds with test hooks, is a server that stands in for every host, each under its name.
 */
class ReleaseSource(internal val app:String,private val test:String="") {
 internal fun newest(installed:String):ReleaseFile? = open(RELEASES){connection->
  val out=ByteArrayOutputStream()
  connection.inputStream.use{it.copyUpTo(MAX_LIST,out){}}
  newestRelease(out.toString("UTF-8"),app,installed)
 }

 /** Writes [file] to [out]; throws when it is not the file the list names. [alive] throws once the download is no longer wanted. */
 internal fun download(file:ReleaseFile,out:OutputStream,alive:()->Unit,progress:(Int)->Unit)=open(file.url){connection->
  val size=connection.contentLengthLong
  connection.inputStream.use{copyRelease(file,it,size,out,alive,progress)}
 }

 private fun <T> open(url:String,read:(HttpURLConnection)->T):T {
  val connection=URL(if(test.isEmpty())url else "$test/${url.removePrefix("https://")}").openConnection() as HttpURLConnection
  try{
   connection.connectTimeout=TIMEOUT_MS
   connection.readTimeout=TIMEOUT_MS
   // Android's own names the device's model and build.
   connection.setRequestProperty("User-Agent","mygs")
   check(connection.responseCode==200){"HTTP ${connection.responseCode}"}
   return read(connection)
  }finally{connection.disconnect()}
 }
}

internal fun copyRelease(file:ReleaseFile,input:InputStream,size:Long,out:OutputStream,alive:()->Unit,progress:(Int)->Unit){
 val digest=MessageDigest.getInstance("SHA-256")
 var done=0L
 var shown=-1
 input.copyUpTo(MAX_APK,out){bytes->
  alive()
  done+=bytes.remaining()
  digest.update(bytes)
  val percent=if(size>0)(100*done/size).toInt().coerceAtMost(100) else 0
  if(percent!=shown){shown=percent;progress(percent)}
 }
 check(digest.digest().hex()==file.sha256){"APK hash mismatch"}
}

/** Copies the whole stream and tells [part] of each piece; throws past [limit] bytes. */
private fun InputStream.copyUpTo(limit:Long,out:OutputStream,part:(java.nio.ByteBuffer)->Unit){
 val buffer=ByteArray(64*1024)
 var total=0L
 while(true){
  val n=read(buffer)
  if(n<0)return
  total+=n
  check(total<=limit){"Too large"}
  part(java.nio.ByteBuffer.wrap(buffer,0,n))
  out.write(buffer,0,n)
 }
}
