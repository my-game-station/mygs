package app.mygs.core.group

/** The words of a refusal, from its code (never the host's message). English only: core has no string catalogue. */
object GroupWords {
 /** [device]: the device the code is about (null reads "this device"); [waitSecs]: for "wait", shown as m:ss. */
 fun refusal(code:String,device:String?,waitSecs:Int?):String {
  val d=device?:"this device"
  // A sentence that opens with the fallback is capitalised; a device name keeps its own case.
  val D=device?:"This device"
  val w=waitSecs?.coerceAtLeast(0)?.let{"%d:%02d".format(it/60,it%60)}?:"a moment"
  val line=when(code){
   "busy"->"$D is busy. Try again after the game."
   "wrong-pick"->"That number did not match."
   "rejected"->"$D said no."
   "expired"->"The request timed out."
   "full"->"The group is full."
   "wait"->"Try again in $w."
   "waiting"->"A request is already waiting."
   "connection-required","unreachable"->"Could not reach $d."
   "removed"->"This device was removed from the group."
   "not-member"->"$D does not know this device yet."
   "update-required"->"Update MyGS on $d."
   "remote-install-off"->"Installing from other devices is off on $d."
   "remote-uninstall-off"->"Removing from other devices is off on $d."
   else->"Something went wrong."
  }
  return line
 }
}
