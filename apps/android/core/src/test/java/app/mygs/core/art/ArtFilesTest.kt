package app.mygs.core.art

import app.mygs.core.library.Game
import app.mygs.receiver.FeatureResponse
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.nio.file.Files

class ArtFilesTest {
 private val game=Game("h".repeat(64),"a".repeat(64),"Game","",true,true,false,"steam",false)
 private fun reply(status:Int,body:String="",etag:String?=null)=FeatureResponse.decode(
  ("""{"request_id":1,"status":$status,"length":${body.length},"content_type":"image/png","etag":${etag?.let{"\"$it\""}?:"null"}}"""+"\n"+body).toByteArray(),1)
 private fun folder()=Files.createTempDirectory("art").toFile()

 @Test fun a_kept_file_is_given_with_no_request_and_an_unchanged_one_downloads_nothing(){
  val dir=folder();val asked=mutableListOf<String?>()
  ArtFiles(dir){_,_,etag->asked+=etag;reply(200,"one","v1")}.fetch(game,ArtKind.COVER)
  // The next run: the file is there before the host is asked.
  var answer:FeatureResponse?=reply(304)
  val next=ArtFiles(dir){_,_,etag->asked+=etag;answer}
  val kept=next.kept(game,ArtKind.COVER)!!
  assertEquals("one",kept.readText());assertEquals(listOf<String?>(null),asked)
  assertFalse(next.checked(game,ArtKind.COVER))
  // Asked with the ETag kept: unchanged, nothing written, and asked once per run.
  assertEquals(kept to false,next.recheck(game,ArtKind.COVER))
  assertEquals(listOf(null,"v1"),asked)
  assertTrue(next.checked(game,ArtKind.COVER))
  next.recheck(game,ArtKind.COVER);assertEquals(2,asked.size)
  // A changed picture replaces the file and says so.
  answer=reply(200,"two","v2")
  val third=ArtFiles(dir){_,_,_->answer}
  assertEquals(true,third.recheck(game,ArtKind.COVER).second)
  assertEquals("two",third.kept(game,ArtKind.COVER)!!.readText())
  // The host has none now: the file goes.
  answer=reply(404)
  val fourth=ArtFiles(dir){_,_,_->answer}
  assertEquals(null to true,fourth.recheck(game,ArtKind.COVER))
  assertNull(fourth.kept(game,ArtKind.COVER))
 }

 @Test fun a_host_that_does_not_answer_keeps_the_file_and_is_asked_again(){
  val dir=folder()
  ArtFiles(dir){_,_,_->reply(200,"one","v1")}.fetch(game,ArtKind.COVER)
  var asked=0
  val files=ArtFiles(dir){_,_,_->asked++;null}
  assertEquals("one",files.kept(game,ArtKind.COVER)!!.readText())
  assertEquals(false,files.recheck(game,ArtKind.COVER).second)
  assertFalse(files.checked(game,ArtKind.COVER))
  files.recheck(game,ArtKind.COVER);assertEquals(2,asked)
  // Nothing kept and no answer: a failure, so the tile may try again.
  assertThrows(java.io.IOException::class.java){ArtFiles(folder()){_,_,_->null}.fetch(game,ArtKind.COVER)}
  // A busy host is not a host without the picture.
  for(busy in listOf(408,429)){
   assertEquals("one",ArtFiles(dir){_,_,_->reply(busy)}.fetch(game,ArtKind.COVER)!!.readText())
   assertThrows(java.io.IOException::class.java){ArtFiles(folder()){_,_,_->reply(busy)}.fetch(game,ArtKind.COVER)}
  }
 }

 @Test fun a_kept_picture_is_checked_only_with_a_host_that_is_online_and_waits_otherwise(){
  val dir=folder()
  ArtFiles(dir){_,_,_->reply(200,"one","v1")}.fetch(game,ArtKind.COVER)
  var asked=0;var answer:FeatureResponse?=null
  val files=ArtFiles(dir){_,_,_->asked++;answer}
  // Not known to be online (still being looked for, or off): no request that could hold a load thread.
  assertEquals(Recheck.WAIT,files.late(game,ArtKind.COVER,0,online=false));assertEquals(0,asked)
  // Online but no answer: it waits for the next time too.
  assertEquals(Recheck.WAIT,files.late(game,ArtKind.COVER,0,online=true));assertEquals(1,asked)
  answer=reply(304)
  assertEquals(Recheck.SAME,files.late(game,ArtKind.COVER,0,online=true))
 }

 @Test fun a_changed_picture_is_drawn_again_at_every_size_it_was_drawn_at(){
  val dir=folder()
  ArtFiles(dir){_,_,_->reply(200,"one","v1")}.fetch(game,ArtKind.COVER)
  var asked=0
  val files=ArtFiles(dir){_,_,_->asked++;reply(200,"two","v2")}
  val seen=files.version(game,ArtKind.COVER)
  assertEquals(Recheck.REDRAW,files.late(game,ArtKind.COVER,seen,online=true))
  // The same art at a second size: its host is not asked again, and it still hears of the change.
  assertEquals(Recheck.REDRAW,files.late(game,ArtKind.COVER,seen,online=true));assertEquals(1,asked)
  // A picture drawn after the change is current.
  assertEquals(Recheck.SAME,files.late(game,ArtKind.COVER,files.version(game,ArtKind.COVER),online=true))
 }

 @Test fun a_damaged_file_is_discarded_and_downloaded_again(){
  val dir=folder();val asked=mutableListOf<String?>()
  val files=ArtFiles(dir){_,_,etag->asked+=etag;reply(200,"good","v2")}
  val kept=files.fetch(game,ArtKind.COVER)!!
  files.discard(game,ArtKind.COVER)
  assertNull(files.kept(game,ArtKind.COVER))
  assertFalse(kept.exists())
  assertEquals("good",files.fetch(game,ArtKind.COVER)!!.readText())
  // Asked without the ETag of the discarded file.
  assertEquals(listOf<String?>(null,null),asked)
 }

 @Test fun the_folder_is_bounded_and_the_files_used_longest_ago_go_first(){
  val dir=folder()
  val files=ArtFiles(dir){_,_,_->null}
  val made=(1..4).map{i->File(dir,"host").apply{mkdirs()}.resolve("f$i").apply{writeBytes(ByteArray(100));setLastModified(i*10_000L)}}
  files.trim(250)
  assertEquals(listOf(false,false,true,true),made.map{it.isFile})
  files.trim(250);assertEquals(2,made.count{it.isFile})
 }
 /** The app was away (hidden, or a game played): a picture changed on the host meanwhile is asked for again with its ETag. */
 @Test fun forget_asks_each_kept_file_again_with_its_etag(){
  val asked=mutableListOf<String?>()
  var answer=reply(200,"one","v1")
  val files=ArtFiles(folder()){_,_,etag->asked+=etag;answer}
  files.fetch(game,ArtKind.COVER);files.fetch(game,ArtKind.COVER)
  assertEquals(listOf<String?>(null),asked)
  answer=reply(200,"two","v2")
  files.forget()
  assertFalse(files.checked(game,ArtKind.COVER))
  assertEquals("two",files.fetch(game,ArtKind.COVER)!!.readText())
  assertEquals(listOf(null,"v1"),asked)
 }

 /** The logo with its halo comes from hosts that make one; another host's refusal costs only that picture, not its other scaled copies. */
 @Test fun a_host_without_baked_logos_keeps_its_other_kinds(){
  val dir=folder();val asked=mutableListOf<String>()
  val files=ArtFiles(dir){_,path,_->asked+=path.substringAfterLast('/');if(path.endsWith("/title"))reply(400,"") else reply(200,"art","v1")}
  val logo=game.copy(hasLogo=true)
  assertNull(files.fetch(logo,ArtKind.TITLE))
  assertEquals("art",files.fetch(logo,ArtKind.MARK)!!.readText())
  assertEquals("art",files.fetch(logo,ArtKind.THUMB)!!.readText())
  assertEquals(listOf("title","mark","thumb"),asked)
  // A game without a logo has none of either, and is not asked for.
  assertNull(files.fetch(game.copy(hasLogo=false),ArtKind.TITLE));assertEquals(3,asked.size)
 }
 /** The halos the apps made themselves before are deleted, however recent. */
 @Test fun the_old_halo_files_are_deleted(){
  val dir=folder();val files=ArtFiles(dir){_,_,_->reply(200,"art","v1")}
  val kept=files.fetch(game,ArtKind.COVER)!!
  val old=listOf(".look",".tones").map{File(kept.path+it).apply{writeText("x")}}
  files.trim()
  assertTrue(old.none{it.exists()});assertTrue(kept.exists())
 }

 @Test fun small_draws_ask_for_the_scaled_kinds(){
  assertEquals(ArtKind.THUMB,ArtKind.COVER.at(236))
  assertEquals(ArtKind.THUMB,ArtKind.COVER.at(300))
  assertEquals(ArtKind.COVER,ArtKind.COVER.at(440))
  assertEquals(ArtKind.BACKDROP,ArtKind.BACKGROUND.at(1280))
  assertEquals(ArtKind.BACKGROUND,ArtKind.BACKGROUND.at(1920))
  assertEquals(ArtKind.MARK,ArtKind.LOGO.at(640))
  assertEquals(ArtKind.COVER,ArtKind.THUMB.full)
 }

 @Test fun a_kept_full_size_cover_stands_in_for_its_scaled_copy_until_the_copy_arrives(){
  val dir=folder()
  ArtFiles(dir){_,_,_->reply(200,"full","c1")}.fetch(game,ArtKind.COVER)
  val asked=mutableListOf<String>()
  val files=ArtFiles(dir){_,path,etag->asked+="$path $etag";reply(200,"small","t1")}
  // Drawn at once from the full-size file; the check asks for the copy, with no ETag of its own yet.
  assertEquals("full",files.kept(game,ArtKind.THUMB)!!.readText())
  assertEquals(true,files.recheck(game,ArtKind.THUMB).second)
  assertEquals(listOf("/mygs/v1/art/${game.id}/thumb null"),asked)
  assertEquals("small",files.kept(game,ArtKind.THUMB)!!.readText())
  assertEquals("full",files.kept(game,ArtKind.COVER)!!.readText())
 }

 @Test fun a_kept_backdrop_stands_in_for_the_full_background_until_it_arrives(){
  val dir=folder()
  ArtFiles(dir){_,_,_->reply(200,"copy","b1")}.fetch(game,ArtKind.BACKDROP)
  val asked=mutableListOf<String>()
  val files=ArtFiles(dir){_,path,etag->asked+="$path $etag";reply(200,"full","g1")}
  // A wide wallpaper draws the copy at once; its check downloads the full background.
  assertEquals("copy",files.kept(game,ArtKind.BACKGROUND)!!.readText())
  assertEquals(true,files.recheck(game,ArtKind.BACKGROUND).second)
  assertEquals(listOf("/mygs/v1/art/${game.id}/background null"),asked)
  assertEquals("full",files.kept(game,ArtKind.BACKGROUND)!!.readText())
  assertEquals("copy",files.kept(game,ArtKind.BACKDROP)!!.readText())
 }

 @Test fun a_host_from_before_the_scaled_kinds_is_asked_for_the_full_size_art_from_then_on(){
  val dir=folder()
  ArtFiles(dir){_,_,_->reply(200,"full","c1")}.fetch(game,ArtKind.COVER)
  val asked=mutableListOf<String>()
  // Its permission table refuses a route it does not know with 400.
  val files=ArtFiles(dir){_,path,etag->asked+="$path $etag";if(path.endsWith("/thumb"))reply(400) else reply(304)}
  val seen=files.version(game,ArtKind.THUMB)
  assertEquals(Recheck.SAME,files.late(game,ArtKind.THUMB,seen,true))
  assertEquals(listOf("/mygs/v1/art/${game.id}/thumb null","/mygs/v1/art/${game.id}/cover c1"),asked)
  assertTrue(files.checked(game,ArtKind.THUMB))
  assertEquals("full",files.fetch(game,ArtKind.THUMB)!!.readText())
  // Another game on the same host: straight to the full-size kind.
  val other=game.copy(id="b".repeat(64))
  files.fetch(other,ArtKind.THUMB)
  assertEquals("/mygs/v1/art/${other.id}/cover null",asked.last())
  assertEquals(3,asked.size)
 }

 @Test fun art_the_host_has_none_of_goes_only_when_the_full_size_kind_answers_404_too(){
  val dir=folder()
  ArtFiles(dir){_,_,_->reply(200,"full","c1")}.fetch(game,ArtKind.COVER)
  val asked=mutableListOf<String>()
  val files=ArtFiles(dir){_,path,etag->asked+="$path $etag";reply(404)}
  assertEquals(null to true,files.recheck(game,ArtKind.THUMB))
  assertEquals(listOf("/mygs/v1/art/${game.id}/thumb null","/mygs/v1/art/${game.id}/cover c1"),asked)
  assertNull(files.kept(game,ArtKind.THUMB))
  assertNull(files.kept(game,ArtKind.COVER))
 }

 @Test fun a_404_for_a_scaled_copy_keeps_the_full_size_file_and_draws_it(){
  val dir=folder()
  ArtFiles(dir){_,_,_->reply(200,"full","c1")}.fetch(game,ArtKind.COVER)
  val asked=mutableListOf<String>()
  // A host whose route table lacks the scaled kinds answers not-found for them.
  val files=ArtFiles(dir){_,path,etag->asked+="$path $etag";if(path.endsWith("/thumb"))reply(404) else reply(304)}
  val seen=files.version(game,ArtKind.THUMB)
  assertEquals(Recheck.SAME,files.late(game,ArtKind.THUMB,seen,true))
  assertEquals(listOf("/mygs/v1/art/${game.id}/thumb null","/mygs/v1/art/${game.id}/cover c1"),asked)
  assertEquals("full",files.kept(game,ArtKind.THUMB)!!.readText())
  assertEquals("full",files.fetch(game,ArtKind.THUMB)!!.readText())
  assertEquals("full",files.kept(game,ArtKind.COVER)!!.readText())
  // Settled for this run: no further requests for this art.
  assertEquals(2,asked.size)
 }
}
