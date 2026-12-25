package app.mygs.receiver.usb

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbEndpoint
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import app.mygs.receiver.HapticActuator
import app.mygs.receiver.HapticPattern
import app.mygs.receiver.InputCapture

/**
 * Reads a wired Xbox 360 or Xbox One pad over USB when Android itself does not list it as a
 * controller (a TV or box whose kernel has no driver for it). Its reports reach the activity as
 * the key and joystick events a pad Android knows would send, so the screens, the overlay and
 * the stream ([app.mygs.receiver.PadProfile]) treat it as any other pad. Main thread, except each
 * pad's own read thread. Not tested on hardware.
 *
 * [opened] registers the pad's event id, key and motors for its stream slot. [left] clears that slot on unplug.
 */
class XboxUsbDriver(private val activity:Activity,private val input:InputCapture,private val enabled:()->Boolean,
 private val opened:(Int,String,HapticActuator)->Unit,private val left:(Int)->Unit) {
 private val usb=activity.getSystemService(UsbManager::class.java)
 private val main=Handler(Looper.getMainLooper())
 private val pads=HashMap<String,Pad>()
 /** Pads whose permission was asked since they were plugged in: a refusal is not asked again until then. */
 private val asked=HashSet<String>()
 private var started=false
 /** Started before: a TV that wakes may list a pad over USB before Android's own driver has it. */
 private var again=false
 private val scan=Runnable{scan()}
 private val receiver=object:BroadcastReceiver(){
  override fun onReceive(context:Context,intent:Intent){
   @Suppress("DEPRECATION") val device=intent.getParcelableExtra<UsbDevice>(UsbManager.EXTRA_DEVICE)
   when(intent.action){
    // Android's own driver, where there is one, needs a moment to list the pad as a controller.
    UsbManager.ACTION_USB_DEVICE_ATTACHED->{main.removeCallbacks(scan);main.postDelayed(scan,SETTLE_MS)}
    UsbManager.ACTION_USB_DEVICE_DETACHED->device?.let{asked.remove(it.deviceName);close(it.deviceName)}
    PERMISSION->scan()
   }
  }
 }

 fun start(){
  if(started||usb==null)return
  started=true
  val filter=IntentFilter().apply{addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED);addAction(UsbManager.ACTION_USB_DEVICE_DETACHED);addAction(PERMISSION)}
  if(Build.VERSION.SDK_INT>=33)activity.registerReceiver(receiver,filter,Context.RECEIVER_NOT_EXPORTED) else activity.registerReceiver(receiver,filter)
  if(again)main.postDelayed(scan,SETTLE_MS) else scan()
  again=true
 }
 /** Gives the pads back, for the app in front. Without the releases of what they held: a held B would act as Back on the hidden screen. */
 fun stop(){
  if(!started)return
  started=false;main.removeCallbacks(scan)
  runCatching{activity.unregisterReceiver(receiver)}
  pads.keys.toList().forEach{close(it,tell=false)}
 }
 private fun scan(){
  if(!started||!enabled())return
  val devices=runCatching{usb!!.deviceList.values.toList()}.getOrDefault(emptyList())
  for(d in devices){
   if(d.deviceName in pads)continue
   val (iface,family)=padInterface(d)?:continue
   if(androidHas(d))continue
   if(usb!!.hasPermission(d))open(d,iface,family)
   else if(asked.add(d.deviceName)){
    // Android fills in the device and the answer, so the intent must be mutable; it names this app only.
    val flags=if(Build.VERSION.SDK_INT>=31)PendingIntent.FLAG_MUTABLE else 0
    runCatching{usb.requestPermission(d,PendingIntent.getBroadcast(activity,0,Intent(PERMISSION).setPackage(activity.packageName),flags))}
   }
  }
 }
 private fun padInterface(d:UsbDevice):Pair<UsbInterface,XboxFamily>? {
  for(i in 0 until d.interfaceCount){val f=d.getInterface(i);xboxFamily(f.interfaceClass,f.interfaceSubclass,f.interfaceProtocol)?.let{return f to it}}
  return null
 }
 /** Android already lists this pad as a controller: its own driver has it, and it is left alone. */
 private fun androidHas(d:UsbDevice)=InputDevice.getDeviceIds().any{id->
  val i=InputDevice.getDevice(id)
  i!=null&&!i.isVirtual&&i.vendorId==d.vendorId&&i.productId==d.productId&&(i.sources and InputDevice.SOURCE_GAMEPAD==InputDevice.SOURCE_GAMEPAD||i.sources and InputDevice.SOURCE_JOYSTICK==InputDevice.SOURCE_JOYSTICK)
 }
 private fun open(d:UsbDevice,iface:UsbInterface,family:XboxFamily){
  var read:UsbEndpoint?=null;var write:UsbEndpoint?=null
  for(i in 0 until iface.endpointCount){
   val e=iface.getEndpoint(i);if(e.type!=UsbConstants.USB_ENDPOINT_XFER_INT)continue
   if(e.direction==UsbConstants.USB_DIR_IN){if(read==null)read=e} else if(write==null)write=e
  }
  if(read==null)return
  val connection=runCatching{usb!!.openDevice(d)}.getOrNull()?:return
  if(!connection.claimInterface(iface,true)){connection.close();return}
  // Below every id Android gives a device, and never -1 (its virtual device).
  val id=-1000-d.deviceId
  val pad=Pad(id,"usb:${d.deviceName}",connection,iface,read,write,XboxPadProtocol(family))
  input.driverPads[id]=xboxPadDevice(d.vendorId,d.productId,d.productName?:"Xbox pad")
  pads[d.deviceName]=pad
  opened(id,pad.key,pad)
  Log.i(TAG,"pad opened family=$family vendor=0x${Integer.toHexString(d.vendorId)} product=0x${Integer.toHexString(d.productId)}")
  pad.start()
 }
 private fun close(name:String,tell:Boolean=true){
  val pad=pads.remove(name)?:return
  pad.close()
  // Unplugged: everything it held is let go, on the screens and in the stream.
  if(tell)pad.show(XboxReport(0,FloatArray(XBOX_AXES.size)))
  input.driverPads.remove(pad.id)
  left(pad.id)
 }

 /** One claimed pad. Its thread owns all transfers: reads, the replies they ask for, and the motors. */
 private inner class Pad(val id:Int,val key:String,private val connection:UsbDeviceConnection,private val iface:UsbInterface,
  private val read:UsbEndpoint,private val write:UsbEndpoint?,private val protocol:XboxPadProtocol):HapticActuator {
  @Volatile private var running=true
  /** The motor levels asked for (strong in the high byte) and when they end, in uptime milliseconds. */
  @Volatile private var wanted=0
  @Volatile private var until=0L
  private var buttons=0;private var axes=FloatArray(XBOX_AXES.size)
  private val thread=Thread({loop()},"mygs-xbox-usb")

  fun start(){thread.start()}
  fun close(){
   running=false
   runCatching{thread.join(JOIN_MS)}
   runCatching{connection.releaseInterface(iface)};runCatching{connection.close()}
  }
  private fun send(packet:ByteArray){write?.let{connection.bulkTransfer(it,packet,packet.size,WRITE_MS)}}
  private fun loop(){
   val buffer=ByteArray(maxOf(64,read.maxPacketSize));var motors=0
   for(packet in protocol.init())send(packet)
   while(running){
    // A short wait: the motors are written and stopped from this thread between reads.
    val n=connection.bulkTransfer(read,buffer,buffer.size,READ_MS)
    if(n>0){
     val reading=protocol.read(buffer,n)
     reading.reply?.let(::send)
     reading.report?.let{r->main.post{if(running)show(r)}}
    }
    val level=if(SystemClock.uptimeMillis()<until)wanted else 0
    if(level!=motors){send(protocol.rumble(level ushr 8,level and 0xff));motors=level}
   }
   if(motors!=0)send(protocol.rumble(0,0))
  }
  /** Main thread: the changes since the last report, as the events of a pad Android knows. */
  fun show(r:XboxReport){
   val now=SystemClock.uptimeMillis();val changed=r.buttons xor buttons;buttons=r.buttons
   for((bit,code) in XBOX_KEYS)if(changed shr bit and 1==1)
    activity.dispatchKeyEvent(KeyEvent(now,now,if(r.buttons shr bit and 1==1)KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP,code,0,0,id,0,0,InputDevice.SOURCE_GAMEPAD))
   if(!r.axes.contentEquals(axes)){
    axes=r.axes.copyOf()
    val coords=MotionEvent.PointerCoords().apply{XBOX_AXES.forEachIndexed{i,axis->setAxisValue(axis,r.axes[i])}}
    val properties=MotionEvent.PointerProperties().apply{this.id=0;toolType=MotionEvent.TOOL_TYPE_UNKNOWN}
    val e=MotionEvent.obtain(now,now,MotionEvent.ACTION_MOVE,1,arrayOf(properties),arrayOf(coords),0,0,1f,1f,id,0,InputDevice.SOURCE_JOYSTICK,0)
    activity.dispatchGenericMotionEvent(e);e.recycle()
   }
  }

  override val available=write!=null
  override val amplitudeControl=true
  override fun rumble(strong:Int,weak:Int,durationMs:Long):Boolean {
   wanted=strong.coerceIn(0,255) shl 8 or weak.coerceIn(0,255);until=SystemClock.uptimeMillis()+durationMs;return true
  }
  /** One motor level for the whole pattern: its strongest step, for as long as it lasts. */
  override fun play(pattern:HapticPattern){val level=pattern.amplitudes.max();rumble(level,level,pattern.durations.sum())}
  override fun cancel(){until=0}
 }
 private companion object {
  const val TAG="MygsXboxUsb"
  const val PERMISSION="app.mygs.receiver.usb.PERMISSION"
  const val SETTLE_MS=1500L;const val READ_MS=16;const val WRITE_MS=50;const val JOIN_MS=300L
 }
}
