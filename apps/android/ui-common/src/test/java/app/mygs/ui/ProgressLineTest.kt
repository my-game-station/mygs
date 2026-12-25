package app.mygs.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class ProgressLineTest {
 private fun near(from:Float,to:Float,at:ClosedFloatingPointRange<Float>){assertEquals(from,at.start,1e-4f);assertEquals(to,at.endInclusive,1e-4f)}
 /** The PC's values (docs/design.md, Motion): 30% of the track, in from outside one end and out past the other. */
 @Test fun the_piece_runs_from_end_to_end(){
  near(0f,0f,runningPiece(0f));near(0f,0.1f,runningPiece(0.4f/1.3f-0.3f/1.3f))
  near(0.35f,0.65f,runningPiece(0.5f));near(1f,1f,runningPiece(1f))
 }
 @Test fun reduced_motion_has_eight_even_still_pieces(){
  val all=stillPieces();assertEquals(8,all.size)
  near(1/32f,3/32f,all.first());near(29/32f,31/32f,all.last())
 }
}
