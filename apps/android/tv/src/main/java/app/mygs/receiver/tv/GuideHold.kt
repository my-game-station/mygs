package app.mygs.receiver.tv

/**
 * What a controller's Guide button does while a game plays. Released before [LONG_MS], it opens the overlay on the
 * release; still held after [LONG_MS], the game gets one Guide tap ([due]) without waiting for the release, and the
 * overlay never shows. With the overlay open, the press closes it at once. The caller passes no repeats ([fresh]).
 *
 * A button mapper on the TV that starts MyGS on a short Guide press keeps the release for itself: MyGS then gets
 * the press, no release, and a launch ([relaunch]) that stands for the release, and the next press arrives
 * numbered as a repeat of the first.
 */
class GuideHold(private val now:()->Long) {
 enum class Action { OPEN, CLOSE, TO_GAME, SWALLOW }
 /** When Guide went down with the overlay closed; -1 when it is up, went down to close, or already went to the game. */
 private var at=-1L
 /** A press with the overlay closed returns SWALLOW: the caller asks [due] [LONG_MS] later. */
 fun key(down:Boolean,open:Boolean):Action {
  if(down){
   if(open){at=-1;return Action.CLOSE}
   at=now();return Action.SWALLOW
  }
  val held=at>=0;at=-1
  // Not after the overlay opened another way while Guide was held.
  return if(held&&!open)Action.OPEN else Action.SWALLOW
 }
 /** [LONG_MS] after the press: one nothing ended goes to the game. */
 fun due():Action {val from=at;if(from<0||now()-from<LONG_MS)return Action.SWALLOW;at=-1;return Action.TO_GAME}
 /** MyGS was started again while it plays: a mapper took the release of a short press, so this is the release. */
 fun relaunch(open:Boolean)=key(false,open)
 private var downTime=-1L
 /** Whether a Guide event is a release or a new press: a press with a new down time is new whatever its repeat count says. */
 fun fresh(down:Boolean,repeat:Int,downTime:Long):Boolean {
  if(!down)return true
  val new=repeat==0||downTime!=this.downTime
  this.downTime=downTime
  return new
 }
 /** The overlay closed another way, the window lost focus, or the stream stopped: nothing is held. */
 fun reset(){at=-1}
 companion object { const val LONG_MS=1000L }
}
