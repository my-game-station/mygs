package app.mygs.receiver

import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ViewConfiguration

/** Reserved TV remote keys. A release and any repeats of a handled key stay local. */
class TvStatsKey {
 data class Result(val consume:Boolean,val toggle:Boolean)
 private var menuDown=false
 private var menuToggled=false

 fun key(code:Int,action:Int,repeat:Int,heldMs:Long,longPressMs:Int):Result {
  val down=action==KeyEvent.ACTION_DOWN
  if(code==KeyEvent.KEYCODE_INFO||code==KeyEvent.KEYCODE_PROG_RED)
   return Result(true,down&&repeat==0)
  if(code!=KeyEvent.KEYCODE_MENU)return Result(false,false)
  if(down&&repeat==0){menuDown=true;menuToggled=false}
  val toggle=menuDown&&!menuToggled&&heldMs>=longPressMs
  if(toggle)menuToggled=true
  if(action==KeyEvent.ACTION_UP)menuDown=false
  return Result(true,toggle)
 }

 fun reset(){menuDown=false;menuToggled=false}
}

/** A short stationary four-finger tap (three fingers open the keyboard, [TrackpadGesture]). Once claimed, its remaining events stay local. */
class StatsTap(private val slop:Int) {
 enum class Result { PASS, CLAIM, CONSUME, TOGGLE }
 private val origins=mutableMapOf<Int,Pair<Float,Float>>()
 private var invalid=false
 private var claimed=false

 fun touch(e:MotionEvent):Result {
  val action=e.actionMasked
  if(action==MotionEvent.ACTION_DOWN){origins.clear();invalid=false;claimed=false}
  if(action==MotionEvent.ACTION_DOWN||action==MotionEvent.ACTION_POINTER_DOWN){
   val i=e.actionIndex
   origins[e.getPointerId(i)]=e.getX(i) to e.getY(i)
   if(e.pointerCount>4)invalid=true
  }
  val time=e.eventTime-e.downTime
  if(time>ViewConfiguration.getTapTimeout()*3||action==MotionEvent.ACTION_CANCEL)invalid=true
  for(i in 0 until e.pointerCount){
   val start=origins[e.getPointerId(i)]?:continue
   val dx=e.getX(i)-start.first;val dy=e.getY(i)-start.second
   if(dx*dx+dy*dy>slop*slop)invalid=true
  }
  if(!claimed&&!invalid&&e.pointerCount==4&&origins.size==4&&action==MotionEvent.ACTION_POINTER_DOWN){
   claimed=true
   return Result.CLAIM
  }
  val used=claimed
  if(action==MotionEvent.ACTION_UP||action==MotionEvent.ACTION_CANCEL){
   claimed=false
   if(used&&!invalid)return Result.TOGGLE
  }
  return if(used)Result.CONSUME else Result.PASS
 }
}
