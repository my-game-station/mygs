package app.mygs.ui

import android.hardware.display.DisplayManager
import android.os.Handler
import android.os.HandlerThread
import android.os.Process
import android.util.Log
import android.view.Choreographer
import android.view.Display
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.platform.LocalView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import app.mygs.receiver.VsyncFeed

/** While [on] and the app is started, gives the receiver each screen refresh time from a display-priority thread of
 * its own, so a busy UI thread cannot break the pacing. Off leaves the receiver on its newest-frame path. */
@Composable fun VsyncTicks(on:Boolean){
 val view=LocalView.current
 val lifecycle=LocalLifecycleOwner.current.lifecycle
 DisposableEffect(on,lifecycle){
  var ticks:VsyncThread?=null
  // Followed by the lifecycle, not composition: a stopped app recomposes nothing, so a stream that ends meanwhile
  // would leave the thread ticking until the app returns.
  val observer=LifecycleEventObserver{_,event->
   if(event==Lifecycle.Event.ON_START&&on&&ticks==null)ticks=VsyncThread(view.display,view.context.getSystemService(DisplayManager::class.java))
   if(event==Lifecycle.Event.ON_STOP){ticks?.stop();ticks=null}
  }
  lifecycle.addObserver(observer)
  onDispose{lifecycle.removeObserver(observer);ticks?.stop()}
 }
}

/** A Choreographer on its own looper, as Moonlight's choreographer thread does. The period is read
 * from the display at the start and when the display changes (a refresh rate match), not per frame. */
private class VsyncThread(private val display:Display?,private val displays:DisplayManager?) {
 private val thread=HandlerThread("mygs-vsync",Process.THREAD_PRIORITY_DISPLAY).apply{start()}
 private val handler=Handler(thread.looper)
 // Thread-confined to [thread] from here on.
 private var periodNs=period()
 private var choreographer:Choreographer?=null
 private var windowStartNs=0L;private var ticks=0;private var late=0;private var lastNs=0L
 private val tick=object:Choreographer.FrameCallback{
  override fun doFrame(frameNs:Long){
   VsyncFeed.tick(frameNs,periodNs)
   choreographer?.postFrameCallback(this)
   // One line every 10 s: ticks, and gaps of two refreshes or more this thread itself missed.
   if(lastNs>0&&frameNs-lastNs>=2*periodNs-periodNs/2)late++
   lastNs=frameNs;ticks++
   if(windowStartNs==0L)windowStartNs=frameNs
   else if(frameNs-windowStartNs>=10_000_000_000L){Log.i("MygsPlayback","vsync_thread ticks=$ticks late=$late periodUs=${periodNs/1000}");windowStartNs=frameNs;ticks=0;late=0}
  }
 }
 private val listener=object:DisplayManager.DisplayListener{
  override fun onDisplayAdded(id:Int){}
  override fun onDisplayRemoved(id:Int){}
  override fun onDisplayChanged(id:Int){if(id==display?.displayId){periodNs=period();Log.i("MygsPlayback","vsync_thread periodUs=${periodNs/1000}")}}
 }
 init {
  handler.post{
   displays?.registerDisplayListener(listener,handler)
   choreographer=Choreographer.getInstance().also{it.postFrameCallback(tick)}
   Log.i("MygsPlayback","vsync_thread start periodUs=${periodNs/1000}")
  }
 }
 private fun period()=(1e9/(display?.refreshRate?.takeIf{it>0}?:60f)).toLong()
 /** Stops on its own thread, after any tick in flight, so no tick lands after the feed stops. */
 fun stop(){
  handler.post{
   displays?.unregisterDisplayListener(listener)
   choreographer?.removeFrameCallback(tick);choreographer=null
   VsyncFeed.stop()
  }
  thread.quitSafely()
 }
}
