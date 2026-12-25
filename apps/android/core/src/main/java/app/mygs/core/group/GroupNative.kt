package app.mygs.core.group

import app.mygs.receiver.Native

/** The native group calls ([Native]); tests pass a fake. Each blocks: call off the main thread. */
interface GroupNative {
 fun init(dir:String,name:String,kind:String):String
 fun wait(dir:String,seen:Long,timeoutMs:Long):String
 fun nearby(dir:String):String
 fun ask(dir:String,target:String):String
 /** Test hook only: ask device [device] at [address], which no LAN search finds. */
 fun askAddress(dir:String,address:String,device:String):String=throw UnsupportedOperationException()
 fun cancel(dir:String,request:String):Boolean
 fun decide(dir:String,request:String,pick:Int,groupName:String?):String
 fun leave(dir:String):String
 fun remove(dir:String,device:String):String
 fun renameGroup(dir:String,name:String):String
 fun renameDevice(dir:String,name:String):String
 fun listenStart(dir:String,port:Int):Boolean
 fun listenStop()
}

object NativeGroup:GroupNative {
 override fun init(dir:String,name:String,kind:String)=Native.groupInit(dir,name,kind)
 override fun wait(dir:String,seen:Long,timeoutMs:Long)=Native.groupWait(dir,seen,timeoutMs)
 override fun nearby(dir:String)=Native.groupNearby(dir)
 override fun ask(dir:String,target:String)=Native.groupAsk(dir,target)
 override fun askAddress(dir:String,address:String,device:String)=Native.groupAskAddress(dir,address,device)
 override fun cancel(dir:String,request:String)=Native.groupCancel(dir,request)
 override fun decide(dir:String,request:String,pick:Int,groupName:String?)=Native.groupDecide(dir,request,pick,groupName)
 override fun leave(dir:String)=Native.groupLeave(dir)
 override fun remove(dir:String,device:String)=Native.groupRemove(dir,device)
 override fun renameGroup(dir:String,name:String)=Native.groupRename(dir,name)
 override fun renameDevice(dir:String,name:String)=Native.deviceRename(dir,name)
 override fun listenStart(dir:String,port:Int)=Native.listenStart(dir,port)
 override fun listenStop()=Native.listenStop()
}
