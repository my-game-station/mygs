package app.mygs.core.updates

import org.json.JSONObject
import java.io.OutputStream
import java.security.MessageDigest

internal const val APK_CHUNK = 1024 * 1024
internal const val MAX_APK = 512L * APK_CHUNK
internal const val APK_TYPE = "application/vnd.android.package-archive"
private val digestPattern = Regex("[0-9a-f]{64}")

internal data class AppVersion(val name:String,val code:Long,val signer:String) {
 fun updates(installed:AppVersion)=name==installed.name&&signer==installed.signer&&code>installed.code
 val infoPath get()="/mygs/v1/client-updates/$name/info/$signer/$code"
}

internal data class UpdatePackage(val app:AppVersion,val version:String,val sha256:String,val size:Long) {
 fun acceptsArchive(installed:AppVersion,archive:AppVersion?)=archive==app&&app.updates(installed)
 fun chunk(offset:Long)="/mygs/v1/client-updates/${app.name}/apk/$sha256/$offset"

 companion object {
  fun parse(json:JSONObject,installed:AppVersion):UpdatePackage {
   val app=AppVersion(json.getString("package"),json.getLong("versionCode"),json.getString("signerSha256"))
   val info=UpdatePackage(app,json.getString("versionName"),json.getString("sha256"),json.getLong("size"))
   require(app.updates(installed)&&digestPattern.matches(info.sha256)&&info.size in 1..MAX_APK)
   require(info.version.length in 1..80&&info.version.none{it.isISOControl()})
   return info
  }
 }
}

internal fun ByteArray.hex()=joinToString(""){"%02x".format(it)}

internal fun downloadApk(info:UpdatePackage,out:OutputStream,read:(Long)->ByteArray,progress:(Int)->Unit){
 val digest=MessageDigest.getInstance("SHA-256")
 var offset=0L
 while(offset<info.size){
  val bytes=read(offset)
  check(bytes.size.toLong()==minOf(APK_CHUNK.toLong(),info.size-offset)){"Unexpected APK chunk length"}
  out.write(bytes)
  digest.update(bytes)
  offset+=bytes.size
  progress((100*offset/info.size).toInt())
 }
 check(digest.digest().hex()==info.sha256){"APK hash mismatch"}
}

internal fun canPromptForUpdate(foreground:Boolean,playing:Boolean,typing:Boolean)=foreground&&!playing&&!typing
