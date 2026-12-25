package app.mygs.ui

import org.junit.Assert.*
import org.junit.Test

class CoverArrivalTest{
 @Test fun the_green_ring_and_playing_tag_use_both_kinds_of_play(){
  val cover=java.io.File("src/main/java/app/mygs/ui/Cover.kt").readText()
  assertTrue(cover.contains("val playing=game.isPlaying"))
  assertTrue(cover.contains("if(playing&&stillRing)Box(Modifier.fillMaxSize().border(3.dp,MygsColors.Ok))"))
  assertTrue(cover.contains("playing->Row("))
 }

 @Test fun launcherSkeletonOnlyShowsWhileArtIsPending(){
  assertFalse(showCoverFace(skeletonUntilDecoded=true,pending=true))
  assertTrue(showCoverFace(skeletonUntilDecoded=true,pending=false))
 }

 @Test fun a_revealed_cached_cover_returns_at_full_opacity(){
  assertEquals(1f,coverStartAlpha(launcher=true,cached=true,revealed=true),0f)
  assertEquals(0f,coverStartAlpha(launcher=true,cached=true,revealed=false),0f)
  assertEquals(0f,coverStartAlpha(launcher=true,cached=false,revealed=false),0f)
  assertEquals(1f,coverStartAlpha(launcher=false,cached=true,revealed=false),0f)
 }

 @Test fun otherSurfacesKeepTheNameAndStatusFallbackWhilePending(){
  assertTrue(showCoverFace(skeletonUntilDecoded=false,pending=true))
 }
}
