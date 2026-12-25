package app.mygs.receiver

import android.os.Looper
import org.json.JSONObject
import java.security.MessageDigest
import java.util.concurrent.CancellationException
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit

internal interface FeatureTransport {
 fun open(pool:Long):Long
 fun call(id:Long,address:String,certificate:ByteArray,request:String):ByteArray
 fun close(id:Long)
 /** Closes the connections calls of [pool] shared; returns how many were opened. */
 fun release(pool:Long):Int
}
private object NativeFeatureTransport:FeatureTransport {
 override fun open(pool:Long)=Native.featureOpen(pool)
 override fun call(id:Long,address:String,certificate:ByteArray,request:String)=Native.featureCall(id,address,certificate,request)
 override fun close(id:Long)=Native.featureClose(id)
 override fun release(pool:Long)=Native.featureRelease(pool)
}

/** Standalone pinned feature client; its connections prove this device's key. Calls block and
 * must run off the UI thread. Its calls share one connection per host; close cancels queued
 * admission and active native IO and closes that connection, including clients without a Surface. */
class MygsFeatureClient internal constructor(
 private val address:String,
 certificate:ByteArray,
 private val transport:FeatureTransport,
 private val isUiThread:()->Boolean
):AutoCloseable {
 constructor(address:String,certificate:ByteArray):this(address,certificate,NativeFeatureTransport,{Looper.getMainLooper()?.let{it==Looper.myLooper()}==true})
 private val certificate=certificate.copyOf()
 private val lock=Any()
 private var closed=false
 private val pending=mutableSetOf<Long>()
 private val pool=nextPool.incrementAndGet()
 private var calls=0
 private val hostKey=address+":"+MessageDigest.getInstance("SHA-256").digest(certificate).joinToString(""){"%02x".format(it)}

 fun feature(request:String):FeatureResponse {
  check(!isUiThread()){"Feature calls must run off the UI thread"}
  require(request.toByteArray(Charsets.UTF_8).size<=65536){"Feature request exceeds 64KiB"}
  val json=JSONObject(request);val id=json.getLong("request_id")
  val budgetMs=20000L
  val deadline=System.nanoTime()+TimeUnit.MILLISECONDS.toNanos(budgetMs)
  val handle:Long
  synchronized(lock){check(!closed){"Feature client is closed"};check(pending.size<16){"Too many pending feature calls"};handle=transport.open(pool);pending.add(handle);calls++}
  var admission:Semaphore?=null;var acquired=false
  try {
   admission=retainHost(hostKey)
   while(!acquired){
    synchronized(lock){if(closed)throw CancellationException("Feature client closed")}
    val remaining=deadline-System.nanoTime();check(remaining>0){"Feature admission timed out"}
    acquired=admission.tryAcquire(minOf(remaining,TimeUnit.MILLISECONDS.toNanos(20)),TimeUnit.NANOSECONDS)
   }
   synchronized(lock){if(closed)throw CancellationException("Feature client closed")}
   val response=FeatureResponse.decode(transport.call(handle,address,certificate,request),id)
   synchronized(lock){if(closed)throw CancellationException("Feature client closed")}
   return response
  } finally {
   if(acquired)admission?.release()
   if(admission!=null)releaseHost(hostKey)
   synchronized(lock){pending.remove(handle);transport.close(handle)}
  }
 }
 override fun close(){
  val made=synchronized(lock){if(closed)return;closed=true;pending.forEach{transport.close(it)};pending.clear();calls}
  // Connections per client: about one per launcher session when calls share it.
  val connects=transport.release(pool)
  if(made>0)runCatching{android.util.Log.i("MygsFeature","client closed calls=$made connects=$connects")}
 }
 companion object {
  private val nextPool=java.util.concurrent.atomic.AtomicLong()
  private data class HostAdmission(val semaphore:Semaphore=Semaphore(4,true),var references:Int=0)
  private val hosts=mutableMapOf<String,HostAdmission>()
  @Synchronized private fun retainHost(key:String):Semaphore {
   check(hosts.size<64||hosts.containsKey(key)){"Too many active feature hosts"}
   return hosts.getOrPut(key){HostAdmission()}.also{it.references++}.semaphore
  }
  @Synchronized private fun releaseHost(key:String){hosts[key]?.let{it.references--;if(it.references==0)hosts.remove(key)}}
 }
}
