package app.mygs.receiver
object Native {
 init { System.loadLibrary("mygs_android") }
 @JvmStatic external fun feature(address:String,certificate:ByteArray,request:String):ByteArray
 @JvmStatic external fun featureOpen(pool:Long):Long
 @JvmStatic external fun featureCall(handle:Long,address:String,certificate:ByteArray,request:String):ByteArray
 @JvmStatic external fun featureClose(handle:Long)
 /** Closes the shared connections of [pool]; returns how many it opened. */
 @JvmStatic external fun featureRelease(pool:Long):Int
 @JvmStatic external fun open(host:String, certificate:ByteArray):Long
 @JvmStatic external fun command(handle:Long, action:String):Boolean
 /** Full 5 ms PCM events may be returned in one of the supplied worker-owned arrays. A video unit
  * that fits the direct buffer [video] is written there, and [videoHeader] (tag 1, big-endian length) returned. */
 @JvmStatic external fun poll(handle:Long,pcm:ByteArray,timedPcm:ByteArray,video:java.nio.ByteBuffer?,videoHeader:ByteArray,wait:Boolean):ByteArray?
 /** While attached, audio (tags 2 and 3) comes only from [pollAudio] and [poll] skips it; false once the handle closed. */
 @JvmStatic external fun audioLane(handle:Long,attached:Boolean):Boolean
 /** The next audio event in a fresh array, waiting at most [waitMs]; null on timeout or a lane switch. [queuedNs] is the audio the output has not played yet, -1 unknown: the transport conceals a late packet before the output runs dry. */
 @JvmStatic external fun pollAudio(handle:Long,waitMs:Long,queuedNs:Long):ByteArray?
 @JvmStatic external fun wake(handle:Long)
 @JvmStatic external fun stats(handle:Long):String?
 /** One 20 ms frame (960 samples) of mono 48 kHz microphone PCM; sent only to a host listing `microphone-v1`. */
 @JvmStatic external fun microphone(handle:Long,pcm:ShortArray)
 @JvmStatic external fun clearFeedback(handle:Long)
 /** Leaves the session with a close of the game. Blocks until the host has the close; false when it never got there. The handle stays open. */
 @JvmStatic external fun closeGame(handle:Long):Boolean
 /** Blocks until the host answered that close (the game is down, or why not); null without an answer. */
 @JvmStatic external fun closeAnswer(handle:Long):String?
 @JvmStatic external fun close(handle:Long)
 // Join a running game as a controller only (no video). instance is the roster's game instance. attachCommand takes {"type":"arrive","arrivals":[..]}
 // or {"type":"depart","departures":[[slot,generation]]}; attachInput an InputState with pads only.
 // attachPoll returns one JSON event: joined, reply, feedback, error, then ended or failed.
 // attachClose leaves (released pads, Disconnect, close) and frees the handle.
 @JvmStatic external fun attachOpen(endpoint:String,certificate:ByteArray,instance:String):Long
 @JvmStatic external fun attachCommand(handle:Long,json:String)
 @JvmStatic external fun attachInput(handle:Long,json:String)
 /** Only for attachOpen handles; stream handles use poll. */
 @JvmStatic external fun attachPoll(handle:Long):String?
 @JvmStatic external fun attachClose(handle:Long)
 // Every connection to a member host proves this device's key and syncs the group first
 // (groupInit must have run). Blocking: call off the main thread. Each String reply is JSON:
 // the result, or {ok:false, code}.
 @JvmStatic external fun deviceStream(address:String,certificate:ByteArray,action:String):String
 @JvmStatic external fun check(address:String,certificate:ByteArray):String
 /** The member host by its pinned certificate, from [saved] ("" for none) and [hints] `{"reach":[],"names":[]}`
  * raced with the LAN search: `{"ok":true,"address":"ip:port"}` or `{"ok":false}`. */
 @JvmStatic external fun locate(saved:String,hints:String,certificate:ByteArray,timeoutMs:Long):String
 // The trusted group (one group, full trust). [dir] is the app files directory; this device's key
 // and group record live under it. Each returns JSON: a group.status
 // `{me,group,incoming,outgoing,version,removed}`, a reply `{ok,...}`, or `{ok:false, code}`.
 @JvmStatic external fun groupInit(dir:String,name:String,kind:String):String
 /** The status once it changed after [seen] (its `version`), or after [timeoutMs]. */
 @JvmStatic external fun groupWait(dir:String,seen:Long,timeoutMs:Long):String
 /** `{rows:[{type:"device"|"group",...}]}`: alone devices, and groups unless this device is in one. */
 @JvmStatic external fun groupNearby(dir:String):String
 /** Asks to join the nearby device or group [target] (a member invites a device instead): `{ok,request,digits}`. */
 @JvmStatic external fun groupAsk(dir:String,target:String):String
 /** Test hook only: ask the device [device] at [address]. */
 @JvmStatic external fun groupAskAddress(dir:String,address:String,device:String):String
 @JvmStatic external fun groupCancel(dir:String,request:String):Boolean
 /** [pick] -1 is Reject; [groupName] names a new group (both devices alone). */
 @JvmStatic external fun groupDecide(dir:String,request:String,pick:Int,groupName:String?):String
 @JvmStatic external fun groupLeave(dir:String):String
 @JvmStatic external fun groupRemove(dir:String,device:String):String
 @JvmStatic external fun groupRename(dir:String,name:String):String
 @JvmStatic external fun deviceRename(dir:String,name:String):String
 /** Serve join steps and sync on [port] and announce this device, while the app is in the foreground. */
 @JvmStatic external fun listenStart(dir:String,port:Int):Boolean
 @JvmStatic external fun listenStop()
}
