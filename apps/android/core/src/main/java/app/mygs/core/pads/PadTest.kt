package app.mygs.core.pads

import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.floor
import kotlin.math.hypot

// What the controller test page measures from a stream of readings, ported from the desktop's
// padTest.ts: which buttons were pressed at least once, each stick's resting offset (drift)
// and how round its full circle is (circularity error), each trigger's peak and where it
// settles, and whether the touchpad and the motion sensor were used.

/** Sectors a stick's circle is split into; a circle counts once most are reached. */
const val SECTORS=36
private const val CIRCLE_NEEDS=30
/** A stick farther than this from centre at rest is flagged. */
const val DRIFT_LIMIT=0.08f
/** A stick this close to centre counts as released. */
private const val REST=0.25f
private const val TRAIL=240
/** Turning faster than this (degrees per second) counts as moving the controller. */
private const val MOTION=20f

class StickTest {
 /** Farthest reach per sector, 0 when not reached yet. */
 val reach=FloatArray(SECTORS)
 /** Recent positions, oldest first, as x and y pairs. */
 val trail=ArrayDeque<Pair<Float,Float>>()
 /** Distance from centre of the last released position, null before one. */
 var drift:Float?=null
}
class TriggerTest { var peak=0f;var release:Float?=null;var pulled=false }

/** One open test page's findings; the page folds every reading in with [record]. */
class PadTest {
 val tested=BooleanArray(ALL_BUTTONS)
 val sticks=arrayOf(StickTest(),StickTest())
 val triggers=arrayOf(TriggerTest(),TriggerTest())
 var touched=false
 var moved=false

 fun record(r:PadReading){
  r.buttons.forEachIndexed{i,v->if(v>0.5f&&i<tested.size)tested[i]=true}
  // Every position since the last reading, then the reading's own.
  r.trail.forEach(::sticks);sticks(r.axes)
  listOf(PadButton.LT,PadButton.RT).forEachIndexed{n,b->
   val t=triggers[n];val v=r.buttons.getOrElse(b){0f}
   t.peak=maxOf(t.peak,v)
   if(v>0.1f)t.pulled=true else if(t.pulled)t.release=v
  }
  if(r.touches.any{it!=null})touched=true
  if(r.gyro?.any{abs(it)>MOTION}==true)moved=true
 }

 private fun sticks(axes:FloatArray){
  sticks.forEachIndexed{n,s->
   val x=axes[n*2];val y=axes[n*2+1]
   val r=hypot(x,y)
   if(r<REST)s.drift=r
   if(r>0.5f){
    val sector=floor((atan2(y,x)+PI)/(2*PI)*SECTORS).toInt()%SECTORS
    s.reach[sector]=maxOf(s.reach[sector],r)
   }
   val last=s.trail.lastOrNull()
   if(last==null||last.first!=x||last.second!=y){s.trail.addLast(x to y);if(s.trail.size>TRAIL)s.trail.removeFirst()}
  }
 }

 fun testedCount(buttons:List<Int>)=buttons.count{tested[it]}
}

/** Mean distance of the reached circle from a true one, as a fraction; null until a full circle. */
fun circularity(s:StickTest):Float? {
 val reached=s.reach.filter{it>0f}
 if(reached.size<CIRCLE_NEEDS)return null
 return reached.sumOf{abs(1-it).toDouble()}.toFloat()/reached.size
}

/** The sticks card's tag: drift beyond the limit, a stick that settled or circled, or nothing yet. */
fun sticksVerdict(t:PadTest)=when {
 t.sticks.any{(it.drift?:0f)>DRIFT_LIMIT}->"Possible drift"
 t.sticks.any{it.drift!=null||circularity(it)!=null}->"Centred"
 else->"Not tested"
}

/** The triggers card's tag. */
fun triggersVerdict(t:PadTest)=when {
 t.triggers.any{it.pulled&&it.peak<0.98f}->"Stops short of 100%"
 t.triggers.any{it.pulled}->"Full travel"
 else->"Not tested"
}
