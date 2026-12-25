package app.mygs.core.group

/** The group name the approving device's field starts with when two alone devices pair. */
const val DEFAULT_GROUP_NAME="Home"

/** The Devices screens of the group (one layout on phone, TV and desktop). */
sealed interface Screen {
 /** Not in a group: alone devices and groups nearby. [refused]: why the last ask ended (a code). */
 data class Alone(val nearby:List<NearbyRow> = emptyList(),val refused:String?=null):Screen
 /** In a group; [nearby] lists the alone devices it can add. */
 data class InGroup(val view:GroupView,val nearby:List<NearbyRow> = emptyList(),val refused:String?=null):Screen
 /** This device asked (or invited): the two digits to pick on [to], the seconds left. [under]: the page beneath. */
 data class Asking(val digits:Int,val to:String,val secondsLeft:Int,val request:String="",val under:Screen=Alone()):Screen
 /** Another device asks to join: three choices and Reject. [groupNameField]: both alone, so this device names the group. */
 data class Approving(val request:String,val name:String,val choices:List<Int>,val groupNameField:String?,val under:Screen=Alone(),val secondsLeft:Int=0):Screen
 /** A member of [group] invites this device: three choices and Reject. */
 data class Invited(val request:String,val group:String,val from:String,val choices:List<Int>,val under:Screen=Alone(),val secondsLeft:Int=0):Screen
 /** This device learned it was removed from its group; it is alone with a new key. */
 data object Removed:Screen
}

sealed interface Event {
 data class Status(val status:GroupStatus):Event
 data class Nearby(val rows:List<NearbyRow>):Event
 /** One second passed. */
 data object Tick:Event
 /** The owner picked a choice, or Reject (null); the dialog closes. */
 data class Picked(val value:Int?):Event
 /** Back on the approver's dialog: it closes and leaves the request to another member or expiry. Also the end of the Removed notice. */
 data object Dismissed:Event
 data object Cancelled:Event
 /** This device asks (or invites) again: the last refusal is over. */
 data object Asked:Event
 data class Refused(val code:String):Event
 data object Granted:Event
 data object RemovedReply:Event
}

/** The page under a dialog, or the page itself. */
private fun page(screen:Screen):Screen = when(screen){
 is Screen.Asking->screen.under
 is Screen.Approving->screen.under
 is Screen.Invited->screen.under
 Screen.Removed->Screen.Alone()
 else->screen
}

/** The page a status shows: in a group or alone, keeping what was found nearby. */
private fun base(screen:Screen,status:GroupStatus,refused:String?=null):Screen {
 val nearby=when(val p=page(screen)){is Screen.Alone->p.nearby;is Screen.InGroup->p.nearby;else->emptyList()}
 val group=status.group
 return if(group!=null)Screen.InGroup(group,nearby.filter{!it.group},refused) else Screen.Alone(nearby,refused)
}

/** [screen]'s page with [refused] shown on it. */
private fun refusedOn(screen:Screen,refused:String?):Screen = when(val p=page(screen)){
 is Screen.Alone->p.copy(refused=refused)
 is Screen.InGroup->p.copy(refused=refused)
 else->p
}

/** The screen a status shows: a request first (newest last, so the first is the oldest), then this device's own ask. */
private fun shown(screen:Screen,status:GroupStatus):Screen {
 if(status.removed)return Screen.Removed
 val out=status.outgoing
 val under=base(screen,status,out?.refused)
 status.incoming.firstOrNull()?.let{r->
  if(screen is Screen.Approving&&screen.request==r.request)return screen.copy(choices=r.choices,under=under,secondsLeft=r.expiresIn)
  return if(r.group!=null)Screen.Invited(r.request,r.group,r.name,r.choices,under,r.expiresIn)
  else Screen.Approving(r.request,r.name,r.choices,if(status.group==null)DEFAULT_GROUP_NAME else null,under,r.expiresIn)
 }
 if(out!=null&&out.refused==null&&out.digits!=null)return Screen.Asking(out.digits,out.to,out.expiresIn,out.request,under)
 return under
}

fun reduce(screen:Screen,event:Event):Screen = when(event){
 // The status names a removal once: its notice stays until it is read, or until something new happens here.
 is Event.Status->if(screen==Screen.Removed&&event.status.run{group==null&&incoming.isEmpty()&&outgoing==null})screen else shown(screen,event.status)
 is Event.Nearby->when(screen){
  is Screen.Alone->screen.copy(nearby=event.rows)
  is Screen.InGroup->screen.copy(nearby=event.rows.filter{!it.group})
  else->screen
 }
 Event.Tick->when(screen){
  is Screen.Asking->if(screen.secondsLeft<=1)refusedOn(screen,"expired") else screen.copy(secondsLeft=screen.secondsLeft-1)
  // A request's end comes from the host's status; the countdown only stops at 0.
  is Screen.Approving->screen.copy(secondsLeft=(screen.secondsLeft-1).coerceAtLeast(0))
  is Screen.Invited->screen.copy(secondsLeft=(screen.secondsLeft-1).coerceAtLeast(0))
  else->screen
 }
 is Event.Picked,Event.Dismissed->if(screen is Screen.Approving||screen is Screen.Invited||screen==Screen.Removed&&event==Event.Dismissed)page(screen) else screen
 Event.Cancelled->if(screen is Screen.Asking)page(screen) else screen
 is Event.Refused->refusedOn(screen,event.code)
 Event.Asked->if(screen is Screen.Alone||screen is Screen.InGroup)refusedOn(screen,null) else screen
 Event.Granted->screen
 Event.RemovedReply->Screen.Removed
}

/** The line a refusal shows, from its code, when no device or wait is known. */
fun refusalLine(code:String,device:String?=null,waitSecs:Int?=null):String = GroupWords.refusal(code,device,waitSecs)

/** Which step of the join panel shows. */
enum class JoinPhase { None, Name, Pick }

/**
 * The join panel's step for [screen]: the approver of two alone devices names the group first
 * (until [nameConfirmed]), then every dialog picks on the circles.
 */
fun joinPhase(screen:Screen,nameConfirmed:Boolean):JoinPhase = when(screen){
 is Screen.Approving->if(screen.groupNameField!=null&&!nameConfirmed)JoinPhase.Name else JoinPhase.Pick
 is Screen.Asking,is Screen.Invited->JoinPhase.Pick
 else->JoinPhase.None
}
