package app.mygs.core.updates

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.security.MessageDigest

class ReleaseListTest {
 private val sum="AB".repeat(32)
 private val base="https://github.com/my-game-station/mygs/releases/download"
 private fun name(version:String,app:String="tv")="mygs-$app-$version.apk"
 private fun release(version:String,pre:Boolean=false,url:String="$base/v$version/${name(version)}",digest:String="sha256:$sum",name:String=name(version))=
  JSONObject().put("tag_name","v$version").put("prerelease",pre).put("assets",JSONArray().put(
   JSONObject().put("name",name).put("browser_download_url",url).put("digest",digest)))
 private fun newest(installed:String,vararg releases:JSONObject)=newestRelease(JSONArray(releases.toList()).toString(),"tv",installed)

 @Test fun versionsAreOrderedByNumberWithPreReleasesBelowTheirRelease(){
  val order=listOf("0.9.9","0.52.2","0.52.10-beta","0.52.10-beta9","0.52.10-beta10","0.52.10-testing.1","0.52.10-testing.2","0.52.10","1.0.0").map{ReleaseVersion.parse(it)!!}
  assertEquals(order,order.shuffled().sorted())
  assertEquals(0,order[1].compareTo(ReleaseVersion.parse("0.52.2")!!))
  for(bad in listOf("","1","1.2","1.2.3.4","v1.2.3","1.2.3/../x","1.2.x","1.2.3-","1.2.3-a b","-1.2.3"))assertNull(bad,ReleaseVersion.parse(bad))
 }

 @Test fun onlyANewerVersionIsOffered(){
  assertEquals(ReleaseFile("0.60.0","$base/v0.60.0/mygs-tv-0.60.0.apk",sum.lowercase()),newest("0.52.2",release("0.59.0"),release("0.60.0"),release("0.52.2")))
  assertNull(newest("0.60.0",release("0.60.0"),release("0.59.0")))
  assertNull(newest("a local build",release("0.60.0")))
  assertNull(newest("0.52.2",release("0.60.0").put("draft",true)))
 }

 @Test fun preReleasesFollowOnlyAnInstalledPreRelease(){
  assertEquals("0.53.0",newest("0.52.2",release("0.52.2",pre=true),release("0.53.0",pre=true))?.version)
  assertNull(newest("0.52.2",release("0.52.2"),release("0.53.0",pre=true)))
  assertNull("a version the list does not name",newest("0.52.2",release("0.53.0",pre=true)))
  assertEquals("a full release ends it","1.0.0",newest("0.53.0",release("0.53.0",pre=true),release("1.0.0"))?.version)
  assertEquals("1.0.0",newest("0.52.2",release("0.52.2"),release("1.0.0"),release("1.1.0",pre=true))?.version)
 }

 @Test fun aFileOnlyAtItsOneAddressIsAccepted(){
  for(other in listOf(
   "https://example.com/v0.60.0/mygs-tv-0.60.0.apk",
   "http://github.com/my-game-station/mygs/releases/download/v0.60.0/mygs-tv-0.60.0.apk",
   "https://github.com/other/mygs/releases/download/v0.60.0/mygs-tv-0.60.0.apk",
   "https://github.com/my-game-station/mygs/releases/download/v0.52.2/mygs-tv-0.52.2.apk",
   "https://github.com/my-game-station/mygs/releases/download/v0.60.0/mygs-phone-0.60.0.apk",
   "$base/v0.60.0/mygs-tv-0.60.0.apk?x=1",
   "$base/v0.60.0/../v0.1.0/mygs-tv-0.60.0.apk"))assertNull(other,newest("0.52.2",release("0.60.0",url=other)))
  assertNull("another app's file",newest("0.52.2",release("0.60.0",name=name("0.60.0","tv-launcher"))))
  assertEquals("an older one that is right","0.59.0",newest("0.52.2",release("0.59.0"),release("0.60.0",url="https://example.com/x"))?.version)
 }

 @Test fun aFileNeedsItsChecksum(){
  for(bad in listOf("","sha256:12",sum,"md5:$sum","sha256:${"g".repeat(64)}"))assertNull(bad,newest("0.52.2",release("0.60.0",digest=bad)))
 }

 @Test fun aCutOrStrangeListOffersNothing(){
  for(list in listOf("[]","[{}]","[5]","""[{"tag_name":5}]""","""[{"tag_name":"v0.60.0"}]"""))assertNull(list,newestRelease(list,"tv","0.52.2"))
  for(list in listOf("","{}","[{"))assertThrows(org.json.JSONException::class.java){newestRelease(list,"tv","0.52.2")}
 }

 @Test fun theDownloadIsCheckedAgainstTheListsSum(){
  val apk=ByteArray(200_000){(it%251).toByte()}
  val file=ReleaseFile("0.60.0","",MessageDigest.getInstance("SHA-256").digest(apk).hex())
  val out=ByteArrayOutputStream();val shown=mutableListOf<Int>()
  copyRelease(file,apk.inputStream(),apk.size.toLong(),out,{},shown::add)
  assertArrayEquals(apk,out.toByteArray());assertEquals(100,shown.last());assertEquals(shown.distinct(),shown)
  for(other in listOf(apk.copyOf(apk.size-1),apk+1,ByteArray(0)))assertThrows(IllegalStateException::class.java){
   copyRelease(file,other.inputStream(),-1,ByteArrayOutputStream(),{},{})
  }
  assertThrows("given up",InterruptedException::class.java){copyRelease(file,apk.inputStream(),-1,ByteArrayOutputStream(),{throw InterruptedException()},{})}
 }

 @Test fun theArchiveMustBeTheInstalledAppSignedTheSameAndNewer(){
  val installed=AppVersion("app.mygs.tv",92,"a".repeat(64))
  val file=ReleaseFile("0.60.0","",sum)
  val archive=installed.copy(code=93)
  assertTrue(file.acceptsArchive(installed,archive,"0.60.0"))
  assertFalse("another certificate",file.acceptsArchive(installed,archive.copy(signer="b".repeat(64)),"0.60.0"))
  assertFalse("another app",file.acceptsArchive(installed,archive.copy(name="app.mygs.phone"),"0.60.0"))
  assertFalse("an older build",file.acceptsArchive(installed,archive.copy(code=91),"0.60.0"))
  assertFalse("the same build",file.acceptsArchive(installed,archive.copy(code=92),"0.60.0"))
  assertFalse("an old file under a new number",file.acceptsArchive(installed,archive,"0.52.2"))
  assertFalse("not an APK",file.acceptsArchive(installed,null,null))
 }

 @Test fun theNewerSourceWinsAndAHostOnATie(){
  fun best(host:String?,online:String?)=bestOffer(host?.let{"host" to it},online?.let{"online" to it}){it.second}?.first
  assertEquals("host",best("0.60.0","0.60.0"));assertEquals("host",best("0.61.0","0.60.0"));assertEquals("online",best("0.59.0","0.60.0"))
  assertEquals("host",best("0.60.0",null));assertEquals("online",best(null,"0.60.0"));assertNull(best(null,null))
  assertEquals("a host's build without a number","online",best("local","0.60.0"))
 }
}
