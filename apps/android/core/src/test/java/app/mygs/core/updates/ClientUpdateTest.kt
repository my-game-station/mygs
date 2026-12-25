package app.mygs.core.updates

import org.junit.Assert.*
import org.junit.Test
import java.security.MessageDigest
import java.io.ByteArrayOutputStream

class ClientUpdateTest {
 private val installed=AppVersion("app.mygs.tv",59,"a".repeat(64))
 private val apk="test apk".toByteArray()
 private val update=UpdatePackage(installed.copy(code=60),"0.29.0",hash(apk),apk.size.toLong())

 @Test fun onlyNewerVersionsOfTheInstalledPackageAndSignerAreOffered(){
  assertTrue(update.app.updates(installed))
  assertFalse(update.app.copy(code=59).updates(installed))
  assertFalse(update.app.copy(code=58).updates(installed))
  assertFalse(update.app.copy(name="app.mygs.phone").updates(installed))
  assertFalse(update.app.copy(signer="b".repeat(64)).updates(installed))
 }

 @Test fun corruptBytesAndWrongArchiveIdentityAreRefused(){
  val out=ByteArrayOutputStream()
  downloadApk(update,out,{apk},{})
  assertArrayEquals(apk,out.toByteArray())
  assertTrue(update.acceptsArchive(installed,update.app))
  assertFalse(update.acceptsArchive(installed,update.app.copy(signer="b".repeat(64))))
  assertFalse(update.acceptsArchive(installed,update.app.copy(code=61)))
  assertFalse(update.acceptsArchive(installed.copy(code=60),update.app))
  assertThrows(IllegalStateException::class.java){
   downloadApk(update,ByteArrayOutputStream(),{ByteArray(apk.size)},{})
  }
  assertThrows(IllegalStateException::class.java){
   downloadApk(update,ByteArrayOutputStream(),{byteArrayOf(1)},{})
  }
 }

 @Test fun exactChunkLengthsAndProgressAreUsedAcrossAnApk(){
  val bytes=ByteArray(APK_CHUNK+2){(it%251).toByte()}
  val metadata=update.copy(sha256=hash(bytes),size=bytes.size.toLong())
  val out=ByteArrayOutputStream()
  val offsets=mutableListOf<Long>()
  val progress=mutableListOf<Int>()
  downloadApk(metadata,out,{offset->
   offsets.add(offset)
   bytes.copyOfRange(offset.toInt(),minOf(bytes.size,offset.toInt()+APK_CHUNK))
  },{progress.add(it)})
  assertEquals(listOf(0L,APK_CHUNK.toLong()),offsets)
  assertEquals(listOf(99,100),progress)
  assertArrayEquals(bytes,out.toByteArray())
 }

 private fun hash(bytes:ByteArray)=MessageDigest.getInstance("SHA-256").digest(bytes).hex()

 @Test fun activeStreamBackgroundAndTypingPreventTheInstallerPrompt(){
  var active=false
  var foreground=true
  var typing=false
  var prompts=0
  val canInstall={canPromptForUpdate(foreground,active,typing)}
  fun prompt(){if(canInstall())prompts++}
  active=true
  prompt()
  active=false
  foreground=false
  prompt()
  foreground=true
  typing=true
  prompt()
  assertEquals(0,prompts)
  typing=false
  prompt()
  assertEquals(1,prompts)
 }
}
