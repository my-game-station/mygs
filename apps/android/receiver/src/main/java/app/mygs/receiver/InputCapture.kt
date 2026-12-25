package app.mygs.receiver
import android.view.*
import org.json.*
/** Full-state packets; keys use Linux evdev codes rather than Android codes. */
enum class TouchMode { TRACKPAD,NATIVE,OFF }
/** What Android reports about a controller, for [PadProfile]. */
/** [d]'s sources without a joystick that has no sticks ([controllerSources]). */
fun controllerSources(d:InputDevice)=controllerSources(d.sources,d.getMotionRange(MotionEvent.AXIS_X,InputDevice.SOURCE_JOYSTICK)!=null&&d.getMotionRange(MotionEvent.AXIS_Y,InputDevice.SOURCE_JOYSTICK)!=null)
/** A joystick with stick axes, or an external gamepad with A and B, including digital-only ones. */
fun isStreamPad(device:InputDevice):Boolean =
 !device.isVirtual&&isStreamPadSource(controllerSources(device),device.hasKeys(KeyEvent.KEYCODE_BUTTON_A,KeyEvent.KEYCODE_BUTTON_B).all{it},
  android.os.Build.VERSION.SDK_INT<29||device.isExternal)
/** [sources] as [controllerSources] gives them. A gamepad source with A and B is not enough: the TV's built-in "virtual-search" device claims both and is no controller, so a stickless pad must be external. */
internal fun isStreamPadSource(sources:Int,faceButtons:Boolean,external:Boolean)=
 sources and InputDevice.SOURCE_GAMEPAD==InputDevice.SOURCE_GAMEPAD&&faceButtons&&external||
 sources and InputDevice.SOURCE_JOYSTICK==InputDevice.SOURCE_JOYSTICK
fun padDevice(d:InputDevice)=PadDevice(d.vendorId,d.productId,d.name?:"",
 d.motionRanges.filter{it.isFromSource(InputDevice.SOURCE_JOYSTICK)}.associate{it.axis to it.min},
 d.getMotionRange(MotionEvent.AXIS_X,InputDevice.SOURCE_JOYSTICK)?.flat?:0f,d.hasKeys(KeyEvent.KEYCODE_BUTTON_C)[0])
/** A touchpad contact on the virtual controller, normalized 0..1. */
data class TouchPoint(val x:Float,val y:Float,val id:Int=-1)
/** The on-screen controller's state, set by the phone's controls. [buttons] are [PadBit] bits. */
class VirtualPad {
 var buttons=0
 val leftStick=FloatArray(2);val rightStick=FloatArray(2);val triggers=FloatArray(2);val dpad=IntArray(2)
 /** Rad/s and m/s² in the controller frame; sent only when all three motion fields are set. */
 var gyro:FloatArray?=null;var acceleration:FloatArray?=null;var motionTimestampNs:Long?=null
 var touchpad:List<TouchPoint> = emptyList()
 fun neutral(){buttons=0;leftStick.fill(0f);rightStick.fill(0f);triggers.fill(0f);dpad.fill(0);gyro=null;acceleration=null;motionTimestampNs=null;touchpad=emptyList()}
 internal fun json()=controllerJson(buttons,leftStick,rightStick,triggers,dpad,gyro,acceleration,motionTimestampNs,touchpad)
}
/** The state of a single controller lane (the phone's touch controls or a controllers-only join). */
sealed interface Source { data class Physical(val id:Int?=null):Source; data class Virtual(val pad:VirtualPad):Source }
/** What the host's `input_capabilities` lets this receiver send: anything else makes the host drop all screen input. */
data class Allowed(val keyboard:Boolean=false,val mouse:Boolean=false,val buttons:Boolean=false,val scroll:Boolean=false){
 companion object { fun from(caps:JSONObject?)=Allowed(caps?.optBoolean("keyboard")==true,caps?.optBoolean("relative_mouse")==true,caps?.optBoolean("mouse_buttons")==true,caps?.optBoolean("scroll")==true) }
}
/** One `ControllerState` (input/myinput), clamped to the host's limits; motion goes out complete or not at all. */
internal fun controllerJson(buttons:Int,left:FloatArray,right:FloatArray,triggers:FloatArray,dpad:IntArray,gyro:FloatArray?=null,acceleration:FloatArray?=null,motionTimestampNs:Long?=null,touchpad:List<TouchPoint> = emptyList()):JSONObject {
 fun axes(v:FloatArray,min:Float,max:Float)=JSONArray(v.map{if(it.isFinite())it.coerceIn(min,max) else 0f})
 val c=JSONObject().put("buttons",buttons and PadBit.WIRE_MASK).put("left_stick",axes(left,-1f,1f)).put("right_stick",axes(right,-1f,1f)).put("triggers",axes(triggers,0f,1f)).put("dpad",JSONArray(dpad.map{it.coerceIn(-1,1)}))
 val motion=gyro?.size==3&&acceleration?.size==3&&motionTimestampNs!=null&&motionTimestampNs>0
 if(motion)c.put("gyro",axes(gyro!!,-40f,40f)).put("acceleration",axes(acceleration!!,-160f,160f)).put("motion_timestamp_ns",motionTimestampNs).put("motion_frame","controller")
 else c.put("gyro",JSONObject.NULL).put("acceleration",JSONObject.NULL)
 return c.put("touchpad",JSONArray(touchpad.take(2).mapIndexed{i,p->JSONObject().put("id",if(p.id in 0..1)p.id else i).put("x",p.x.coerceIn(0f,1f)).put("y",p.y.coerceIn(0f,1f)).put("pressure",1f)}))
}
/**
 * Every attached controller keeps its own mapping and state ([PadState]).
 */
class InputCapture {
 companion object {
  /** Most characters one packet carries (input/myinput `MAX_TEXT_CHARS`). */
  const val TEXT_WINDOW=256
  const val TEXT_REPEAT_MS=1000L
  /** Controller events as they arrive instead of once per display frame (Android 11 and later), or batched again when [on] is false. Call once the view is attached. */
  fun unbuffered(view:View,on:Boolean=true){if(android.os.Build.VERSION.SDK_INT>=30)view.requestUnbufferedDispatch(if(on)InputDevice.SOURCE_CLASS_JOYSTICK else InputDevice.SOURCE_CLASS_NONE)}
 }
 /** One line of input evidence in the device log; never a typed key. */
 fun note(line:String){android.util.Log.i("MygsInput",line)}
 internal val pads=HashMap<Int,PadState>();private var logged=0
 private fun pad(id:Int,device:InputDevice?):PadState {
  val only=if(id==-1)onlyPad() else null
  if(id==-1)virtualOwner=only?.id
  return pads.getOrPut(only?.id?:id){newPad(driverPads[id]?:(only?:device?.takeIf(::isStreamPad))?.let(::padDevice)?:PadDevice())}
 }
 /** The one attached controller the virtual device's (id -1) events were taken for; null when it could not be told. */
 internal var virtualOwner:Int?=null
 /** Pads the built-in USB driver reads (usb/XboxUsbDriver), by the id their events carry: Android has no device to describe them. */
 val driverPads=java.util.concurrent.ConcurrentHashMap<Int,PadDevice>()
 internal fun newPad(d:PadDevice)=PadState(PadProfile(d)){deadZone}
 /** Swaps A with B and X with Y of the attached controllers (Swap face buttons, input.swap_face_buttons). */
 @Volatile var swapFaceButtons=false
 /** The attached controllers' stick dead zone (0..1, the phone's Stick deadzone) in place of the one each reports; null (the TV) keeps theirs. */
 @Volatile var deadZone:Float?=null
 /** Left and right mouse buttons swapped (Swap mouse buttons, streaming.swap_mouse_buttons). */
 @Volatile var swapMouseButtons=false
 /** The wheel's sign flipped (Reverse scroll, streaming.reverse_scroll). */
 @Volatile var reverseScroll=false
 private fun keyboardAttached()=InputDevice.getDeviceIds().any{id->InputDevice.getDevice(id)?.let{!it.isVirtual&&it.keyboardType==InputDevice.KEYBOARD_TYPE_ALPHABETIC}==true}
 /** Some TVs deliver a controller's events from the virtual device (id -1): then the one attached controller describes them. */
 private fun onlyPad()=InputDevice.getDeviceIds().toList().mapNotNull{InputDevice.getDevice(it)}.filter(::isStreamPad).singleOrNull()
 /** The canonical bit ([PadBit]) of a controller key, or -1 for any other key. Presses nothing. */
 @Synchronized fun padBit(e:KeyEvent):Int=if(isPadKey(e.keyCode,e.flags and KeyEvent.FLAG_FALLBACK!=0,e.source,e.device?.let(::controllerSources)?:0))pad(e.deviceId,e.device).profile.bit(e.keyCode,e.scanCode) else -1
 // The launcher screens' own view of each pad, apart from the stream's [pads], so menus change nothing a stream reads.
 // A virtual-device (-1) pad is described by the one attached controller, read again when controllers come or go.
 internal val menuPads=HashMap<Int,PadState>()
 private fun menuPad(id:Int,device:InputDevice?)=menuPads.getOrPut(id){newPad(driverPads[id]?:device?.takeIf(::isStreamPad)?.let(::padDevice)?:onlyPad()?.let(::padDevice)?:PadDevice())}
 /** [padBit] for the launcher's screens: the same mapping, kept apart from the stream. */
 @Synchronized fun menuBit(e:KeyEvent):Int=if(isPadKey(e.keyCode,e.flags and KeyEvent.FLAG_FALLBACK!=0,e.source,e.device?.let(::controllerSources)?:0))menuPad(e.deviceId,e.device).profile.bit(e.keyCode,e.scanCode) else -1
 /** The pad's trigger values (0..1) read from its own trigger axes, for the screens; null when its triggers are buttons only. */
 @Synchronized fun menuTriggers(e:MotionEvent):FloatArray?=menuPad(e.deviceId,e.device).takeIf{it.profile.leftTriggers.isNotEmpty()||it.profile.rightTriggers.isNotEmpty()}?.also{it.axes(e::getAxisValue)}?.triggers
 /** True when the pad sending [e] has trigger axes: its digital L2 and R2 are then left to the axes on the screens. */
 @Synchronized fun menuAnalogTriggers(e:KeyEvent):Boolean=menuPad(e.deviceId,e.device).profile.let{it.leftTriggers.isNotEmpty()||it.rightTriggers.isNotEmpty()}
 /** A device came: the screens describe the virtual device's (-1) pad again, since one attached pad may now be two. The stream's
  * state is left alone, so a remote reconnecting mid-game never releases a button the player still holds. */
 @Synchronized fun deviceAdded(){menuPads.remove(-1)}
 /** True when one pad holds all the requested canonical buttons. */
 @Synchronized fun anyPadHolds(buttons:Int)=pads.any{(id,pad)->id!=-1&&pad.buttons and buttons==buttons}
 // Events from the virtual device (id -1) are let go with the controller they came from, or with any device when that is not known.
 // A remote, keyboard or mouse leaving keeps them: Android no longer describes a removed device, so its owner was noted when they began.
 @Synchronized fun deviceRemoved(id:Int){pads.remove(id);menuPads.remove(id);menuPads.remove(-1);if(virtualOwner==null||virtualOwner==id){pads.remove(-1);virtualOwner=null};touchpads.remove(id)}
 /** A pad's own gyro and acceleration ([PadSensors]); kept on its state, nothing before the pad's first event. */
 @Synchronized fun padMotion(id:Int,sample:MotionSample){pads[id]?.motion=sample}
 private fun sonyTouchpadOwner(device:InputDevice):Int? =
  device.takeIf(::isStreamPad)?.id?:InputDevice.getDeviceIds().toList().mapNotNull{InputDevice.getDevice(it)}
   .singleOrNull{isStreamPad(it)&&it.vendorId==device.vendorId&&it.productId==device.productId}?.id
 internal class SonyTouchpad {
  val contacts=TouchpadContacts()
  var touches:List<TouchPoint> = emptyList()
  var click=false
 }
 internal val touchpads=HashMap<Int,SonyTouchpad>()
 /** Fingers on a Sony pad's touchpad lift, as when pointer capture ends and its events stop. */
 @Synchronized fun touchpadLifted(){touchpads.values.forEach{it.contacts.clear();it.touches=emptyList()}}
 @Volatile var nativeTouchSupported=false
 @Volatile var relativeMouseSupported=false
 @Volatile var touchMode=TouchMode.TRACKPAD
 @Volatile var source:Source=Source.Physical()
 /** Phone aim for one physical pad. The writer holds this capture's lock while updating the virtual pad. */
 @Volatile var aim:Pair<Int,VirtualPad>?=null
 @Volatile var allowed=Allowed()
 /** Stream pads each ride in their own slot of `controllers[]`. */
 @Volatile var slots:PadSlots?=null
 private val trackpad=TrackpadGesture()
 private val keys=mutableSetOf<Int>();private var mouseButtons=0;private var latchedMouse=0;private var carriedMouse=0;private val latchedKeys=LinkedHashSet<Int>();private var carriedKeys=LinkedHashSet<Int>();private var virtualButtons=0;private var dx=0;private var dy=0;private val fx=Fraction();private val fy=Fraction();private var sx=0;private var sy=0;private var lastMouseX:Float?=null;private var lastMouseY:Float?=null;private var touches=JSONArray()
 @Synchronized fun key(e:KeyEvent):Boolean {
  val down=e.action==KeyEvent.ACTION_DOWN
  val pad=isPadKey(e.keyCode,e.flags and KeyEvent.FLAG_FALLBACK!=0,e.source,e.device?.let(::controllerSources)?:0)
  val used=pad&&pad(e.deviceId,e.device).key(e.keyCode,e.scanCode,down)
  val code=KeyTable.evdev(e.keyCode)
  // Evidence for a controller that misbehaves: its first keys, never ordinary keyboard keys.
  if((pad||code==null)&&logged<40&&e.repeatCount==0){logged++;android.util.Log.i("MygsInput","key code=${e.keyCode} scan=${e.scanCode} device=${e.deviceId} source=0x${Integer.toHexString(e.source)} flags=0x${Integer.toHexString(e.flags)} down=$down pad=$pad used=$used")}
  if(used)return true
  // A remote is no keyboard: its arrows, OK and Back stay with MyGS and Android. Keys go to the game only with a keyboard attached,
  // since this TV delivers every key from the virtual device and the sender cannot be told.
  if(code==null||!keyboardAttached())return false
  // Android's own d-pad copy of a stick or hat the stream did not take (held across the overlay closing): swallowed, never typed as a key.
  if(e.flags and KeyEvent.FLAG_FALLBACK!=0)return true
  if(down){keys.add(code);latchedKeys.add(code)} else keys.remove(code);return true
 }
 private val stickAge=DiagnosticWindow()
 /** Sticks, triggers and hat by the controller's own profile. Only the newest sample is used: older ones in a batch are already late. */
 @Synchronized fun motion(e:MotionEvent):Boolean {
  // A remote that calls itself a joystick is no controller: its motion is left to Android.
  if(e.isFromSource(InputDevice.SOURCE_JOYSTICK)&&e.device?.let{sticklessJoystick(it.sources,controllerSources(it)==it.sources)}==true)return false
  if(e.isFromSource(InputDevice.SOURCE_JOYSTICK)){
   // Once a second while a stick moves: events a second and the longest wait of a sample in them. Batched dispatch shows as about one event per display frame.
   val now=android.os.SystemClock.uptimeMillis();val sent=if(e.historySize>0)e.getHistoricalEventTime(0) else e.eventTime
   stickAge.sample(now*1_000_000L,(now-sent).coerceAtLeast(0)*1_000_000L)?.let{note("stick_age events=${it.samples} maxMs=${it.maxDurationNs/1_000_000}")}
   pad(e.deviceId,e.device).axes(e::getAxisValue);return true
  }
  // A Sony pad's touchpad is a second device that Android reads as a mouse: its click is the touchpad button, its motion is not the host's pointer.
  // Under pointer capture it reports absolute fingers instead, which go out as the controller's touchpad contacts.
  if(e.isFromSource(InputDevice.SOURCE_TOUCHPAD)&&e.device?.vendorId==0x054c){
   val owner=e.device?.let(::sonyTouchpadOwner)?:return true
   val touchpad=touchpads.getOrPut(owner){SonyTouchpad()}
   val a=e.actionMasked
   if(a==MotionEvent.ACTION_UP||a==MotionEvent.ACTION_CANCEL){touchpad.contacts.clear();touchpad.touches=emptyList()}
   else{val rx=e.device?.getMotionRange(MotionEvent.AXIS_X,e.source);val ry=e.device?.getMotionRange(MotionEvent.AXIS_Y,e.source);val n=e.pointerCount
    touchpad.touches=touchpad.contacts.update(IntArray(n,e::getPointerId),FloatArray(n,e::getX),FloatArray(n,e::getY),if(a==MotionEvent.ACTION_POINTER_UP)e.getPointerId(e.actionIndex) else -1,rx?.min?:0f,rx?.max?:0f,ry?.min?:0f,ry?.max?:0f)}
   touchpad.click=e.buttonState and MotionEvent.BUTTON_PRIMARY!=0;return true
  }
  // Pointer capture: x and y are already the motion since the last event, with no screen edge and no pointer acceleration.
  if(e.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)){mouseButtons=e.buttonState and 31;latchedMouse=latchedMouse or mouseButtons;if(e.actionMasked==MotionEvent.ACTION_SCROLL)scroll(e.getAxisValue(MotionEvent.AXIS_HSCROLL)*120f,e.getAxisValue(MotionEvent.AXIS_VSCROLL)*120f)else{dx+=fx.add(batched(e.historySize,e::getHistoricalX,e.x));dy+=fy.add(batched(e.historySize,e::getHistoricalY,e.y))};lastMouseX=null;lastMouseY=null;return true}
  if(e.isFromSource(InputDevice.SOURCE_MOUSE)&&e.device?.vendorId==0x054c){
   val owner=e.device?.let(::sonyTouchpadOwner)?:return true
   touchpads.getOrPut(owner){SonyTouchpad()}.click=e.buttonState and MotionEvent.BUTTON_PRIMARY!=0
   return true
  }
  if(e.isFromSource(InputDevice.SOURCE_MOUSE)){mouseButtons=e.buttonState and 31;latchedMouse=latchedMouse or mouseButtons;if(e.actionMasked==MotionEvent.ACTION_SCROLL)scroll(e.getAxisValue(MotionEvent.AXIS_HSCROLL)*120f,e.getAxisValue(MotionEvent.AXIS_VSCROLL)*120f)else{lastMouseX?.let{dx+=fx.add(e.x-it)};lastMouseY?.let{dy+=fy.add(e.y-it)};lastMouseX=e.x;lastMouseY=e.y};return true};return false
 }
 @Synchronized fun touch(e:MotionEvent,width:Int,height:Int):Boolean {
 if(touchMode==TouchMode.OFF){touches=JSONArray();trackpad.cancel();return false}
 if(touchMode==TouchMode.TRACKPAD){
  touches=JSONArray()
  val n=minOf(e.pointerCount,10);val now=android.os.SystemClock.elapsedRealtime()
  trackpad.direct=directTouch&&inputV2Supported;trackpad.sensitivity=touchSensitivity
  // An eleventh finger and later are left out.
  if(e.actionIndex<n)trackpad.touch(e.actionMasked,e.actionIndex,IntArray(n,e::getPointerId),FloatArray(n,e::getX),FloatArray(n,e::getY),now)
  tracked(width,height);return true
 }
 if(!nativeTouchSupported){touches=JSONArray();trackpad.cancel();return false}
 trackpad.cancel();val out=JSONArray();if(e.actionMasked!=MotionEvent.ACTION_CANCEL&&e.actionMasked!=MotionEvent.ACTION_UP){for(i in 0 until minOf(e.pointerCount,10)){if(e.actionMasked==MotionEvent.ACTION_POINTER_UP&&i==e.actionIndex)continue;val id=e.getPointerId(i);if(id<10)out.put(JSONObject().put("id",id).put("x",(e.getX(i)/maxOf(1,width)).coerceIn(0f,1f)).put("y",(e.getY(i)/maxOf(1,height)).coerceIn(0f,1f)).put("pressure",e.getPressure(i).coerceIn(0f,1f)))}};touches=out;return true}
 /** The trackpad's output since the last event into this snapshot's pointer, scroll and picture. */
 private fun tracked(width:Int,height:Int){
  val m=trackpad.takeMove();dx+=fx.add(m[0]);dy+=fy.add(m[1])
  val s=trackpad.takeScroll();scroll(s[0],s[1])
  trackpad.point?.let{p->pointer=pointerMap(p[0],p[1],width,height)?:pointer}
  trackpad.takePinch()?.let{p->pinched(p[0],p[1],p[2],p[3],p[4])}
  if(trackpad.takeKeyboard())keyboardTap()
 }
 /** Scroll in 1/120 notch units: whole notches for any host, the fine steps for one that lists `input-v2`. */
 private fun scroll(x:Float,y:Float){val hx=hfx.add(x);val hy=hfy.add(y);hiX+=hx;hiY+=hy;sx+=nfx.add(hx/120f);sy+=nfy.add(hy/120f)}
 private val hfx=Fraction();private val hfy=Fraction();private val nfx=Fraction();private val nfy=Fraction()
 private var hiX=0;private var hiY=0;private val scrollTotal=LongArray(2);private val motionTotal=LongArray(4);private var pointer:FloatArray?=null
 /** Each pad's battery by device id; it goes out only while [inputV2Supported]. */
 @Volatile var batteries:PadBatteries?=null
 /** The host takes `scroll_total`, `pointer` and pad battery (it lists `input-v2`). */
 @Volatile var inputV2Supported=false
 /** Direct touch (input.touch_mode "direct"): one finger points where it touches; relative when the host lacks `input-v2`. */
 @Volatile var directTouch=false
 /** Touch pointer and scroll gain (input.touch_sensitivity / 100). */
 @Volatile var touchSensitivity=1f
 /** A touch at view px to the picture's 0..1 position, null off the picture. The phone maps through its fit and zoom. */
 @Volatile var pointerMap:(Float,Float,Int,Int)->FloatArray?={x,y,w,h->floatArrayOf((x/maxOf(1,w)).coerceIn(0f,1f),(y/maxOf(1,h)).coerceIn(0f,1f))}
 /** A pinch on the screen: scale factor, focus x and y, pan x and y in view px. */
 @Volatile var pinched:(Float,Float,Float,Float,Float)->Unit={_,_,_,_,_->}
 /** A three-finger tap: the phone opens its keyboard. */
 @Volatile var keyboardTap:()->Unit={}
 /** Keys, clicks and moves typed by the on-screen controls; key codes are Linux evdev. */
 @Synchronized fun virtualKey(evdev:Int,down:Boolean){if(evdev in 1..255){if(down){keys.add(evdev);latchedKeys.add(evdev)} else keys.remove(evdev)}}
 @Synchronized fun virtualMouse(dx:Int,dy:Int){this.dx+=dx;this.dy+=dy}
 /** Wheel or touchpad scroll in notches, fractions kept. */
 @Synchronized fun wheel(h:Float,v:Float){if(h.isFinite()&&v.isFinite())scroll(h*120f,v*120f)}
 @Synchronized fun virtualScroll(dx:Int,dy:Int){scroll(dx*120f,dy*120f)}
 @Synchronized fun virtualMouseButtons(bits:Int){virtualButtons=bits and 31;latchedMouse=latchedMouse or virtualButtons}
 /** The host types text (it lists `text-input-v1`). */
 @Volatile var textSupported=false
 private var typedEnd=0L;private val typed=ArrayDeque<Pair<Long,String>>()
 /** Text typed on the host as keys: each character rides along for [TEXT_REPEAT_MS] so a lost packet only delays it. */
 @Synchronized fun typeText(text:String,now:Long=android.os.SystemClock.uptimeMillis()){
  text.codePoints().forEach{typed.addLast(now to String(Character.toChars(it)));typedEnd++}
  while(typed.size>TEXT_WINDOW)typed.removeFirst()
 }
 /** `{end,chars}` (input/myinput `TextInput`): the characters committed in the last moment, ending at the running count. */
 @Synchronized internal fun textJson(now:Long):JSONObject? {
  while(typed.firstOrNull()?.let{now-it.first>TEXT_REPEAT_MS}==true)typed.removeFirst()
  if(typed.isEmpty())return null
  return JSONObject().put("end",typedEnd).put("chars",typed.joinToString(""){it.second})
 }
 /**
  * Stream pads and the phone's [lane] ride in `controllers[]`. Each seated controller carries its own state.
  * Keys, clicks, scroll and pointer go out only where [allowed].
  */
 @Synchronized fun snapshot(lane:ControllerLane?=null):JSONObject {
  val seated=slots
  val c=when(val s=source){
   is Source.Virtual->s.pad.json()
   is Source.Physical->{
    val id=s.id?:if(seated==null)aim?.first?:pads.keys.singleOrNull() else null
    padJson(id).also{if(id!=null)withBattery(it,id)}
   }
  }
  val a=allowed;val zero=listOf(0,0)
  // A press stays in two snapshots: a tap shorter than one snapshot survives the loss of one datagram.
  val shownKeys=(keys+carriedKeys+latchedKeys).take(128);carriedKeys=LinkedHashSet(latchedKeys);latchedKeys.clear()
  val click=mouseOptions(mouseButtons or virtualButtons or latchedMouse or carriedMouse or (if(touchMode==TouchMode.TRACKPAD&&relativeMouseSupported)trackpad.buttons(android.os.SystemClock.elapsedRealtime()) else 0),swapMouseButtons)
  carriedMouse=latchedMouse;latchedMouse=0
  val wheel=if(reverseScroll)-1 else 1
  val v=JSONObject().put("controller",if(lane==null&&seated==null)c else padJson(null))
   .put("keyboard_keys",JSONArray(if(a.keyboard)shownKeys else emptyList()))
   .put("mouse_delta",JSONArray(if(a.mouse)listOf(dx.coerceIn(-32767,32767),dy.coerceIn(-32767,32767)) else zero))
   .put("mouse_scroll",JSONArray(if(a.scroll)listOf(wheel*sx.coerceIn(-32767,32767),wheel*sy.coerceIn(-32767,32767)) else zero))
   .put("mouse_buttons",if(a.buttons)click else 0)
   .put("touches",if(touchMode==TouchMode.NATIVE&&nativeTouchSupported)touches else JSONArray())
  // Running totals beside the steps, as the desktop sends them: a lost or replaced packet delays motion, it does not lose it.
  if(a.mouse||a.scroll){
   if(a.mouse){motionTotal[0]+=dx;motionTotal[1]+=dy}
   if(a.scroll){motionTotal[2]+=wheel*sx;motionTotal[3]+=wheel*sy}
   v.put("motion_total",JSONArray(motionTotal.toList()))
  }
  if(inputV2Supported&&a.scroll){scrollTotal[0]+=wheel*hiX;scrollTotal[1]+=wheel*hiY;v.put("scroll_total",JSONArray(scrollTotal.toList()))}
  if(inputV2Supported&&a.mouse&&touchMode==TouchMode.TRACKPAD&&directTouch)pointer?.let{v.put("pointer",JSONArray(listOf(it[0],it[1])))}
  if(a.keyboard&&textSupported)textJson(android.os.SystemClock.uptimeMillis())?.let{v.put("text",it)}
  if(lane!=null)v.put("controllers",lane.controllers(c))
  seated?.let{p->
   val all=v.optJSONArray("controllers")?:JSONArray()
   val more=p.states{id->withBattery(padJson(id),id)}
   for(i in 0 until more.length())all.put(more.get(i))
   v.put("controllers",all)
  }
  dx=0;dy=0;sx=0;sy=0;hiX=0;hiY=0;return v
 }
 private fun withBattery(c:JSONObject,id:Int):JSONObject {
  if(inputV2Supported)batteries?.of(id,android.os.SystemClock.elapsedRealtime())?.let{c.put("battery",it)}
  return c
 }
 /** The state of one physical pad, or neutral before it sends any input. */
 private val neutral=VirtualPad()
 private fun padJson(id:Int?):JSONObject {
  val m=id?.let(pads::get)
  val touchpad=id?.let(touchpads::get)
  val buttons=flipped(m?.buttons?:0) or (if(touchpad?.click==true)1 shl PadBit.TOUCHPAD else 0)
  val phoneAim=aim?.takeIf{it.first==id}?.second
  val right=m?.right?:neutral.rightStick
  val combinedRight=if(phoneAim==null)right else FloatArray(2){right[it]+phoneAim.rightStick[it]}
  val motion=m?.motion
  return controllerJson(buttons,m?.left?:neutral.leftStick,combinedRight,m?.triggers?:neutral.triggers,m?.dpad?:neutral.dpad,
   motion?.gyro?:phoneAim?.gyro,motion?.accel?:phoneAim?.acceleration,motion?.timestampNs?:phoneAim?.motionTimestampNs,touchpad?.touches.orEmpty())
 }
 private fun flipped(b:Int):Int {
  if(!swapFaceButtons)return b
  // South with East and West with North: bits 0..3, each pair adjacent.
  return (b and 15.inv()) or ((b and 5) shl 1) or ((b and 10) ushr 1)
 }
 @Synchronized fun clear(){typed.clear();touchpads.clear();trackpad.cancel();pads.clear();virtualOwner=null;keys.clear();latchedKeys.clear();carriedKeys.clear();mouseButtons=0;latchedMouse=0;carriedMouse=0;virtualButtons=0;touches=JSONArray();dx=0;dy=0;sx=0;sy=0;hiX=0;hiY=0;pointer=null;fx.reset();fy.reset();hfx.reset();hfy.reset();nfx.reset();nfy.reset()}
}
/** The whole motion of a captured mouse's event: Android hands over one event a frame, and every sample in it is a step of its own. */
internal fun batched(history:Int,past:(Int)->Float,last:Float):Float{var sum=last;for(i in 0 until history)sum+=past(i);return sum}
/** [bits] with the left (bit 0) and right (bit 1) buttons exchanged when [swap]. */
fun mouseOptions(bits:Int,swap:Boolean)=if(swap)(bits and 3.inv()) or ((bits and 1) shl 1) or ((bits ushr 1) and 1) else bits
/** Motion in whole host pixels from fractional deltas: the part under one pixel carries to the next event instead of being dropped. */
class Fraction {
 private var rest=0f
 fun add(v:Float):Int{rest+=v;val whole=rest.toInt();rest-=whole;return whole}
 fun reset(){rest=0f}
}
