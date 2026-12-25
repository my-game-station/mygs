package app.mygs.core.group

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Build

/**
 * Test hook (built only with -PmygsTestHooks=true): joins a device the LAN search cannot see, such as
 * an emulator behind NAT. `am broadcast -p <package> -a <action> --es address <ip:port> --es device <64-hex id>`
 * asks that device's group as Ask on a nearby row does. Only ADB's shell holds DUMP, so no other app can send it.
 */
class GroupAskHook(private val context:Context,private val group:GroupController,private val action:String):BroadcastReceiver(){
 fun register(){
  if(Build.VERSION.SDK_INT>=33)context.registerReceiver(this,IntentFilter(action),Manifest.permission.DUMP,null,Context.RECEIVER_EXPORTED)
  else context.registerReceiver(this,IntentFilter(action),Manifest.permission.DUMP,null)
 }
 fun unregister(){runCatching{context.unregisterReceiver(this)}}
 override fun onReceive(c:Context,intent:Intent){
  if(intent.action!=action)return
  group.askAddress(intent.getStringExtra("address")?:return,intent.getStringExtra("device")?:return)
 }
}
