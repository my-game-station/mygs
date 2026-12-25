package app.mygs.phone.play

import android.hardware.SensorManager
import android.view.MotionEvent
import android.view.Surface
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInteropFilter
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.sp
import app.mygs.core.virtual.Control
import app.mygs.core.virtual.GyroMode
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.Send
import app.mygs.core.virtual.Side
import app.mygs.core.virtual.SizeDp
import app.mygs.core.virtual.VirtualController
import app.mygs.core.virtual.VirtualInput
import app.mygs.core.virtual.VirtualOut
import app.mygs.core.virtual.place
import app.mygs.core.virtual.sendsMotion
import app.mygs.phone.Motion
import app.mygs.receiver.InputCapture
import app.mygs.receiver.PhoneMotion
import app.mygs.receiver.VirtualPad

private fun Control.isSensor()=this is Control.Gyro||this is Control.Accelerometer||this is Control.Vibration

/** The sensors take no touch and draw nothing. */
internal fun touchLayout(vc:VirtualController):VirtualController=vc.copy(controls=vc.controls.filterNot{it.isSensor()})

/** The phone's gyroscope and accelerometer run only for a layout that uses them. */
fun usesMotion(vc:VirtualController)=vc.gyro.mode!=GyroMode.OFF||vc.sendsMotion()

/**
 * [VirtualInput]'s output into the session: the pad copied into [target] (the pad the capture sends while the
 * controller is virtual), keys, mouse and scroll into [capture]. It keeps what is held for drawing; [changes]
 * counts updates and is read in the draw phase only. [extra] is what is held beside the controller's own buttons
 * (the panel's Guide button). Called under `synchronized(capture)`.
 */
class CaptureOut(private val capture:InputCapture,private val target:VirtualPad,private val extra:()->Int={0},private val onTick:()->Unit):VirtualOut {
 /** Held keys by evdev code (the capture takes 1..255). */
 val keys=BooleanArray(256)
 var clickBits=0;private set
 var changes by mutableIntStateOf(0);private set
 override fun pad(p:VirtualPad){
  target.buttons=p.buttons or extra();p.leftStick.copyInto(target.leftStick);p.rightStick.copyInto(target.rightStick)
  p.triggers.copyInto(target.triggers);p.dpad.copyInto(target.dpad)
  // VirtualInput copies each motion sample and builds a new touchpad list on each change: sharing them is safe.
  target.gyro=p.gyro;target.acceleration=p.acceleration;target.motionTimestampNs=p.motionTimestampNs;target.touchpad=p.touchpad
  changes++
 }
 override fun key(evdev:Int,down:Boolean){capture.virtualKey(evdev,down);if(evdev in 1..255)keys[evdev]=down}
 override fun mouse(dx:Int,dy:Int)=capture.virtualMouse(dx,dy)
 override fun scroll(dx:Int,dy:Int)=capture.virtualScroll(dx,dy)
 override fun clicks(bits:Int){clickBits=bits;capture.virtualMouseButtons(bits)}
 override fun tick()=onTick()
}

/** What the on-screen controller drives: a stream's [PhonePlayer] or a join's [app.mygs.phone.devices.JoinPlayer]. */
interface OnScreenPort {
 val capture:InputCapture
 /** The pad the capture sends while the controller is virtual. */
 val pad:VirtualPad
 /** Buttons held beside the on-screen controller's own: the panel's Guide button. */
 val extra:Int get()=0
 val virtual:VirtualController?
 val showing:Boolean
 /** A pad plays with the layout hidden and the phone's motion still counts. */
 val padMotion:Boolean get()=false
 /** The screen is in the foreground. */
 val shown:Boolean
 /** The phone is the controller, for vibration. */
 fun phoneIsController(on:Boolean)
 /** A press on a control that asks for a vibration tick. */
 fun tick()
 fun changed(now:Boolean)
 /** Runs on each input tick, before the snapshot goes out. */
 var inputTick:()->Unit
}

/** One control ready to draw: its spot in px and its label, measured once per layout. */
class Drawn(val c:Control,val l:Float,val t:Float,val r:Float,val b:Float,val label:TextLayoutResult?,val path:Path?){
 val cx=(l+r)/2;val cy=(t+b)/2;val half=(r-l)/2
}

private fun label(c:Control,kind:Kind):String?=when(c){
 is Control.Button->if(kind==Kind.PS5)when(c.send){Send.SOUTH->"✕";Send.EAST->"○";Send.WEST->"□";Send.NORTH->"△";else->c.send.label(kind)} else c.send.label(kind)
 is Control.Trigger->(if(c.side==Side.LEFT)Send.L2 else Send.R2).label(kind)
 is Control.Key->c.label
 is Control.StickKeys->if(c.up==17&&c.left==30&&c.down==31&&c.right==32)"WASD" else if(c.up==103&&c.left==105&&c.down==108&&c.right==106)"Arrows" else "Keys"
 is Control.Click->when(c.button){0->"L";1->"R";else->"M"}
 is Control.Scroll->"⇅"
 // Sensors draw only in the editor: play leaves them out.
 is Control.Gyro->"Gyro"
 is Control.Accelerometer->"Accel"
 is Control.Vibration->"Vibration"
 else->null
}

private fun shoulder(c:Control)=c is Control.Button&&(c.send==Send.L1||c.send==Send.R1||c.send==Send.L2||c.send==Send.R2)

/** A plus inside a square of side [s] at [l], [t]: the d-pad's outline. */
private fun plus(l:Float,t:Float,s:Float)=Path().apply{
 val a=s/3
 moveTo(l+a,t);lineTo(l+2*a,t);lineTo(l+2*a,t+a);lineTo(l+s,t+a);lineTo(l+s,t+2*a);lineTo(l+2*a,t+2*a)
 lineTo(l+2*a,t+s);lineTo(l+a,t+s);lineTo(l+a,t+2*a);lineTo(l,t+2*a);lineTo(l,t+a);lineTo(l+a,t+a);close()
}

/**
 * The active virtual controller over the stream, in the play area (clear of the notch): semi-transparent white
 * outlines and fills at each control's opacity, the mouse area beneath the rest. Fingers become input through
 * [VirtualInput] on the main thread under the capture's lock; it fades in and out over 220 ms with the session's
 * showing, and hidden it takes no touches. While it shows, the phone is the controller for vibration and
 * the phone's motion runs when the layout uses it.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
fun BoxScope.OnScreenController(player:OnScreenPort){
 val capture=player.capture
 val showing=player.showing
 val ctx=LocalContext.current
 // The phone is the controller while the layout shows: Controller and Both vibration play on the phone.
 DisposableEffect(showing){
  if(showing)player.phoneIsController(true)
  onDispose{if(showing)player.phoneIsController(false)}
 }
 val vc=player.virtual?:return
 val fade=animateFloatAsState(if(showing)1f else 0f,Motion.peer(),label="controller")
 val hidden=!showing&&fade.value==0f
 if(hidden&&!player.padMotion)return
 val view=LocalView.current
 val density=LocalDensity.current.density
 val measurer=rememberTextMeasurer()
 val out=remember{CaptureOut(capture,player.pad,{player.extra},player::tick)}
 BoxWithConstraints(Modifier.matchParentSize()){
  val w=maxWidth.value;val h=maxHeight.value
  val layout=remember(vc){touchLayout(vc)}
  val input=remember(layout,w,h){VirtualInput(layout,SizeDp(w,h),out)}
  fun release(){synchronized(capture){input.releaseAll()};player.changed(true)}
  DisposableEffect(input){onDispose{release()}}
  // Hidden, or the window lost focus (a call, the shade): every finger lets go.
  val focused=LocalWindowInfo.current.isWindowFocused
  LaunchedEffect(input,showing,focused){if(!showing||!focused)release()}
  val motion=usesMotion(vc)
  val sensing=motion&&(showing||player.padMotion)&&player.shown
  DisposableEffect(input,sensing){
   val m=if(sensing)PhoneMotion(ctx.getSystemService(SensorManager::class.java),{view.display?.rotation?:Surface.ROTATION_90}){g,a,t->
    synchronized(capture){input.motion(g,a,t)};player.changed(false)
   }.takeIf{it.start()} else null
   onDispose{m?.stop()}
  }
  // On each input tick, before the snapshot: a sample that went stale (the sensors stopped or stalled) stops counting, and a held auto-fire button flips.
  val ticking=motion||vc.hasAutoFire()
  DisposableEffect(input,ticking){
   if(ticking)player.inputTick={synchronized(capture){input.refresh()}}
   onDispose{player.inputTick={}}
  }

  // Hidden with a pad playing: only the phone's motion runs, nothing draws or takes a touch.
  if(hidden)return@BoxWithConstraints
  val drawn=remember(layout,w,h,density){drawnControls(layout,w,h,density,measurer)}
  val stroke=remember(density){Stroke(2*density)}
  val at=remember{FloatArray(2)}
  val live by rememberUpdatedState(showing)
  Canvas(Modifier.fillMaxSize().graphicsLayer{alpha=fade.value}.pointerInteropFilter{e->
   if(!live)return@pointerInteropFilter false
   // A finger's moves as they arrive, not once per frame, until it lifts.
   if(e.actionMasked==MotionEvent.ACTION_DOWN)view.requestUnbufferedDispatch(e)
   synchronized(capture){
    when(e.actionMasked){
     MotionEvent.ACTION_DOWN,MotionEvent.ACTION_POINTER_DOWN->{
      val i=e.actionIndex;val x=e.getX(i)/density;val y=e.getY(i)/density
      input.down(e.getPointerId(i),x,y)
     }
     MotionEvent.ACTION_MOVE->for(i in 0 until e.pointerCount)input.move(e.getPointerId(i),e.getX(i)/density,e.getY(i)/density)
     MotionEvent.ACTION_UP,MotionEvent.ACTION_POINTER_UP->input.up(e.getPointerId(e.actionIndex))
     MotionEvent.ACTION_CANCEL->input.releaseAll()
    }
   }
   player.changed(e.actionMasked!=MotionEvent.ACTION_MOVE)
   true
  }){
   out.changes
   synchronized(capture){for(i in drawn.indices)draw(drawn[i],player.pad,out.keys,out.clickBits,input,at,stroke)}
  }
 }
}

/** [vc]'s controls on a [w] x [h] dp area, ready to draw at [density]: the mouse area first, beneath the rest. */
fun drawnControls(vc:VirtualController,w:Float,h:Float,density:Float,measurer:TextMeasurer):List<Drawn>{
 val small=TextStyle(fontSize=11.sp,fontWeight=FontWeight.SemiBold,color=Color.White)
 val big=small.copy(fontSize=16.sp)
 return vc.controls.sortedBy{if(it is Control.MouseArea)0 else 1}.map{c->
  val r=place(c,w,h)
  val text=label(c,vc.kind)
  Drawn(c,r.left*density,r.top*density,r.right*density,r.bottom*density,text?.let{measurer.measure(it,if(it.length<=2)big else small)},
   if(c is Control.DPad)plus(r.left*density,r.top*density,(r.right-r.left)*density) else null)
 }
}

/**
 * One control as it stands: [pad], held [keys] (by evdev code) and [clickBits] light what is pressed; [input] places a
 * held floating stick (none in the editor). [at]: scratch for a held floating stick's centre, so a frame allocates nothing.
 */
fun DrawScope.draw(d:Drawn,pad:VirtualPad,keys:BooleanArray,clickBits:Int,input:VirtualInput?,at:FloatArray,stroke:Stroke){
 val c=d.c;val o=c.opacity
 // Faint at rest so the game shows through; a pressed part lights with the stored opacity, never below 20%.
 val line=Color.White.copy(alpha=0.7f*o);val fill=Color.White.copy(alpha=0.16f*o);val held=Color.White.copy(alpha=(0.75f*o).coerceAtLeast(0.2f))
 val tl=Offset(d.l,d.t);val size=Size(d.r-d.l,d.b-d.t);val corner=CornerRadius(8*density,8*density)
 val centre=Offset(d.cx,d.cy)
 when(c){
  is Control.MouseArea->{drawRoundRect(Color.White.copy(alpha=0.05f*o),tl,size,corner);drawRoundRect(Color.White.copy(alpha=0.2f*o),tl,size,corner,stroke)}
  is Control.Stick->{
   // A floating stick held: the ring sits under the thumb, the rest spot stays faint.
   val moved=c.floating&&input?.stickCentre(c.side,at)==true
   if(moved)drawCircle(Color.White.copy(alpha=0.25f*o),d.half,centre,style=stroke)
   val ring=if(moved)Offset(at[0]*density,at[1]*density) else centre
   drawCircle(fill,d.half,ring);drawCircle(line,d.half,ring,style=stroke)
   val s=if(c.side==Side.LEFT)pad.leftStick else pad.rightStick
   drawCircle(held,d.half*0.4f,Offset(ring.x+s[0]*d.half*0.6f,ring.y+s[1]*d.half*0.6f))
  }
  is Control.StickKeys->{drawCircle(fill,d.half,centre);drawCircle(line,d.half,centre,style=stroke)}
  is Control.DPad->{
   val p=d.path!!;drawPath(p,fill);drawPath(p,line,style=stroke)
   val a=(d.r-d.l)/3;val dx=pad.dpad[0];val dy=pad.dpad[1]
   if(dx!=0)drawRect(held,Offset(if(dx<0)d.l else d.l+2*a,d.t+a),Size(a,a))
   if(dy!=0)drawRect(held,Offset(d.l+a,if(dy<0)d.t else d.t+2*a),Size(a,a))
  }
  is Control.Trigger->{
   drawRoundRect(fill,tl,size,corner)
   val v=pad.triggers[if(c.side==Side.LEFT)0 else 1]
   if(v>0f)drawRoundRect(held,tl,Size(size.width,size.height*v),corner)
   drawRoundRect(line,tl,size,corner,stroke)
  }
  is Control.Touchpad->{
   drawRoundRect(fill,tl,size,corner);drawRoundRect(line,tl,size,corner,stroke)
   val pts=pad.touchpad
   for(i in pts.indices)drawCircle(held,6*density,Offset(d.l+pts[i].x*size.width,d.t+pts[i].y*size.height))
  }
  is Control.Button->{
   val down=pad.buttons and (1 shl c.send.bit)!=0
   if(shoulder(c)){drawRoundRect(if(down)held else fill,tl,size,corner);drawRoundRect(line,tl,size,corner,stroke)}
   else{drawCircle(if(down)held else fill,d.half,centre);drawCircle(line,d.half,centre,style=stroke)}
  }
  is Control.Click->{val down=clickBits and (1 shl c.button)!=0;drawCircle(if(down)held else fill,d.half,centre);drawCircle(line,d.half,centre,style=stroke)}
  is Control.Key->{drawRoundRect(if(c.evdev in 1..255&&keys[c.evdev])held else fill,tl,size,corner);drawRoundRect(line,tl,size,corner,stroke)}
  is Control.Scroll,is Control.Gyro,is Control.Accelerometer,is Control.Vibration->{drawRoundRect(fill,tl,size,corner);drawRoundRect(line,tl,size,corner,stroke)}
 }
 d.label?.let{drawText(it,Color.White.copy(alpha=0.9f*o),Offset(d.cx-it.size.width/2f,d.cy-it.size.height/2f))}
}
