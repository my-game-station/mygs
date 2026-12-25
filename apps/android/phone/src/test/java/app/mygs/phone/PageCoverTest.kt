package app.mygs.phone

import androidx.compose.ui.geometry.Size
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PageCoverTest {
 /** Going back from one game and into another showed the first one's picture for a moment. */
 @Test fun a_games_page_never_shows_the_last_games_picture(){
  assertEquals("its own",pagePicture("its own","the last game's",false,true){"its cover, blurred"})
  assertEquals("its cover, blurred",pagePicture(null,"the last game's",false,true){"its cover, blurred"})
  // Without a cover either, nothing: not the last game's.
  assertNull(pagePicture<String>(null,"the last game's",false,true){null})
  // The game the Library already showed goes on without a change.
  assertEquals("kept",pagePicture(null,"kept",true,true){"its cover, blurred"})
  // It has no background at all.
  assertNull(pagePicture(null,"kept",true,false){"its cover, blurred"})
 }

 @Test fun the_cover_takes_the_width_and_its_colours_reach_the_end(){
  val phone=Size(1080f,2412f)
  assertEquals(1620f to 1620f,coverPlace(phone,100f,600,900))
  // A square cover is short: what is below it is stretched to the page's end.
  assertEquals(1080f to 1232f,coverPlace(phone,100f,600,600))
 }

 @Test fun the_colours_round_a_cover_are_clear_where_it_is_sharp(){
  val w=96;val h=144
  val out=roundPixels(IntArray(w*h){0xFF336699.toInt()},w,h)
  fun alpha(y:Int)=out[y*w+w/2] ushr 24
  assertEquals(w*h*3,out.size)
  assertEquals(255,alpha(h/2));assertEquals(255,alpha(h));assertEquals(0,alpha(h+h/2));assertEquals(255,alpha(2*h-1));assertEquals(255,alpha(2*h+h/2))
  // It runs in without a step.
  assertTrue((h until h+h/2).zipWithNext().all{(a,b)->alpha(a)>=alpha(b)&&alpha(a)-alpha(b)<40})
  assertEquals(0x336699,out[(h/2)*w] and 0xFFFFFF)
 }
}
