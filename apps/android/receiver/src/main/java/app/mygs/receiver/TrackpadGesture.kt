package app.mygs.receiver

import kotlin.math.abs
import kotlin.math.hypot

/**
 * The phone's screen as the host's mouse, fed MotionEvent by MotionEvent ([touch], with Android's action codes).
 * One finger moves the pointer and a quick tap clicks, as before; a still hold of [holdMs] then a drag holds the left
 * button; two fingers scroll, or pinch the picture when they spread or close; a two-finger tap right-clicks; a
 * three-finger tap asks for the keyboard. In [direct] mode one finger places the pointer under it and a moving finger
 * drags with the left button. Fingers past the gesture's first ones and a gesture's leftover finger move nothing.
 */
class TrackpadGesture(private val slop:Float=12f,private val holdMs:Long=450) {
 /** Pointer and scroll gain, 1 as before. */
 var sensitivity=1f
 /** Absolute direct touch: one finger points ([point]) instead of moving the pointer. */
 var direct=false
 private enum class Mode { NONE, MOVE, DRAG, SCROLL, PINCH, LIFT }
 private var mode=Mode.NONE
 private val lastX=HashMap<Int,Float>();private val lastY=HashMap<Int,Float>();private val travel=HashMap<Int,Float>()
 /** The gesture's fingers in the order they came down; only the first two steer it. */
 private val order=ArrayList<Int>()
 private var down=0L;private var most=0;private var tap=true
 private var leftUntil=0L;private var rightUntil=0L
 private var mx=0f;private var my=0f;private var sx=0f;private var sy=0f
 private var keyboard=false
 private var pinch:FloatArray?=null
 /** Direct mode: the last place a finger pointed, in the view's px. */
 var point:FloatArray?=null;private set

 fun touch(action:Int,index:Int,ids:IntArray,xs:FloatArray,ys:FloatArray,now:Long){
  when(action){
   DOWN->{cancel();down=now;tap=true;add(ids[index],xs[index],ys[index]);if(direct)point=floatArrayOf(xs[index],ys[index])}
   POINTER_DOWN->{if(order.isEmpty())return;add(ids[index],xs[index],ys[index]);if(mode==Mode.MOVE)mode=Mode.NONE}
   MOVE->move(ids,xs,ys,now)
   POINTER_UP->{
    val id=ids[index];if(id !in lastX)return
    lastX.remove(id);lastY.remove(id);order.remove(id)
    // Lifting one of a gesture's fingers ends its scroll or pinch; the finger left behind moves nothing.
    if(most>1)mode=Mode.LIFT
   }
   UP->{
    if(order.isEmpty())return
    val quick=now-down<=if(most==1)TAP_MS else MULTI_TAP_MS
    if(tap&&quick&&mode!=Mode.DRAG)when(most){1->leftUntil=now+LEASE_MS;2->rightUntil=now+LEASE_MS;3->keyboard=true}
    lastX.clear();lastY.clear();travel.clear();order.clear();mode=Mode.NONE
   }
   CANCEL->cancel()
  }
 }

 private fun add(id:Int,x:Float,y:Float){
  if(id in lastX)return
  lastX[id]=x;lastY[id]=y;travel[id]=0f;order.add(id);most=maxOf(most,order.size)
 }

 private fun move(ids:IntArray,xs:FloatArray,ys:FloatArray,now:Long){
  if(order.isEmpty())return
  held(now)
  val ddx=HashMap<Int,Float>(4);val ddy=HashMap<Int,Float>(4)
  for(i in ids.indices){
   val id=ids[i];val lx=lastX[id]?:continue;val ly=lastY[id]!!
   val dx=xs[i]-lx;val dy=ys[i]-ly
   ddx[id]=dx;ddy[id]=dy;lastX[id]=xs[i];lastY[id]=ys[i]
   val t=travel.getValue(id)+abs(dx)+abs(dy);travel[id]=t
   if(t>=slop)tap=false
  }
  if(mode==Mode.LIFT)return
  if(order.size==1&&most==1){
   val id=order[0];val dx=ddx[id]?:return;val dy=ddy[id]!!
   if(mode==Mode.NONE&&travel.getValue(id)>=slop)mode=Mode.MOVE
   if(direct){point=floatArrayOf(lastX.getValue(id),lastY.getValue(id));return}
   mx+=dx*sensitivity;my+=dy*sensitivity;return
  }
  if(mode==Mode.DRAG){
   // A held drag keeps following its first finger.
   val id=order[0];val dx=ddx[id]?:return;val dy=ddy[id]!!
   if(direct)point=floatArrayOf(lastX.getValue(id),lastY.getValue(id)) else {mx+=dx*sensitivity;my+=dy*sensitivity}
   return
  }
  if(order.size<2||most>2)return
  val a=order[0];val b=order[1]
  val adx=ddx[a]?:0f;val ady=ddy[a]?:0f;val bdx=ddx[b]?:0f;val bdy=ddy[b]?:0f
  val cx=(adx+bdx)/2;val cy=(ady+bdy)/2
  val ax=lastX.getValue(a);val ay=lastY.getValue(a);val bx=lastX.getValue(b);val by=lastY.getValue(b)
  val now2=hypot(ax-bx,ay-by);val was=hypot((ax-adx)-(bx-bdx),(ay-ady)-(by-bdy))
  if(mode==Mode.NONE){
   spread+=now2-was;pan+=abs(cx)+abs(cy)
   if(abs(spread)>=slop*2)mode=Mode.PINCH else if(pan>=slop)mode=Mode.SCROLL
  }
  when(mode){
   Mode.SCROLL->{
    // Content follows the fingers: fingers down scroll up (positive wheel), fingers left scroll right.
    sx-=cx*UNITS_PER_PX*sensitivity;sy+=cy*UNITS_PER_PX*sensitivity
   }
   Mode.PINCH->if(was>0f){
    val p=pinch?:floatArrayOf(1f,0f,0f,0f,0f).also{pinch=it}
    p[0]*=now2/was;p[1]=(ax+bx)/2;p[2]=(ay+by)/2;p[3]+=cx;p[4]+=cy
   }
   else->{}
  }
 }
 private var spread=0f;private var pan=0f

 /** A single finger held still for [holdMs] starts a drag. */
 private fun held(now:Long){
  if(mode==Mode.NONE&&most==1&&order.size==1&&tap&&now-down>=holdMs)mode=Mode.DRAG
 }

 /**
  * The mouse buttons this gesture holds now (bit 0 left, bit 1 right): a tap's click for [LEASE_MS] so it spans an
  * input tick, a held drag, and in direct mode a moving finger.
  */
 fun buttons(now:Long):Int {
  held(now)
  var b=0
  if(now<leftUntil||mode==Mode.DRAG||(direct&&mode==Mode.MOVE))b=b or 1
  if(now<rightUntil)b=b or 2
  return b
 }
 /** The pointer motion since the last call, in px times [sensitivity]. */
 fun takeMove():FloatArray{val m=floatArrayOf(mx,my);mx=0f;my=0f;return m}
 /** Scroll since the last call in 1/120 notch units (horizontal, vertical), signed like the wheel. */
 fun takeScroll():FloatArray{val s=floatArrayOf(sx,sy);sx=0f;sy=0f;return s}
 /** True once after a three-finger tap. */
 fun takeKeyboard():Boolean{val k=keyboard;keyboard=false;return k}
 /** The pinch since the last call: scale factor, focus x and y, pan x and y in px; null when there was none. */
 fun takePinch():FloatArray?{val p=pinch;pinch=null;return p}
 fun cancel(){mode=Mode.NONE;lastX.clear();lastY.clear();travel.clear();order.clear();most=0;tap=false;leftUntil=0;rightUntil=0;mx=0f;my=0f;sx=0f;sy=0f;keyboard=false;pinch=null;spread=0f;pan=0f}

 companion object {
  /** MotionEvent's action codes, so the recogniser runs without Android. */
  const val DOWN=0;const val UP=1;const val MOVE=2;const val CANCEL=3;const val POINTER_DOWN=5;const val POINTER_UP=6
  const val TAP_MS=200L;const val MULTI_TAP_MS=300L;const val LEASE_MS=80L
  /** Two-finger scroll: one notch (120 units) per 60 px. */
  const val UNITS_PER_PX=2f
 }
}
